mod tokenizer;

use indexmap::IndexMap;
use rand::{Rng, RngExt};
use smol_str::SmolStr;

use crate::generator::{Constraints, Error, Generator, MAX_REJECTIONS, Result};

pub use tokenizer::Tokenizer;

type FreqMap = IndexMap<Option<SmolStr>, i32>;

/// Maximum length of generated string to prevent infinite loops in cyclic or near-cyclic models.
pub const MAX_LEN: usize = 64;

pub struct Markov {
    id: Option<String>,
    freqs: IndexMap<Option<SmolStr>, FreqMap>,
    target_min: Option<usize>,
    target_max: Option<usize>,
    reject: Vec<String>,
    tokenizer: Tokenizer,
}

pub struct MarkovStats {
    pub total_states: usize,
    pub avg_branching: f64,
    pub avg_entropy: f64,
    pub perplexity: f64,
    pub dead_ends: usize,
}

impl Markov {
    pub fn train(
        id: Option<String>,
        data: &[impl AsRef<str>],
        target_min: Option<usize>,
        target_max: Option<usize>,
        reject: impl IntoIterator<Item = impl ToString>,
        tokenizer: Tokenizer,
        uniform: bool,
    ) -> Self {
        let mut freqs: IndexMap<Option<SmolStr>, FreqMap> = IndexMap::new();

        for word in data {
            let mut tokens = tokenizer.tokenize(word.as_ref()).into_iter();
            let mut token = None;
            loop {
                let next = tokens.next();
                let freq = freqs.entry(token.map(|s| SmolStr::new(s))).or_insert_with(IndexMap::new);

                if uniform {
                    freq.entry(next.map(|s| SmolStr::new(s))).or_insert(1);
                } else {
                    *freq.entry(next.map(|s| SmolStr::new(s))).or_insert(0) += 1;
                }

                token = next;

                if token.is_none() {
                    break;
                }
            }
        }

        Self {
            id,
            freqs,
            target_min,
            target_max,
            reject: reject.into_iter().map(|s| s.to_string()).collect(),
            tokenizer: tokenizer,
        }
    }

    pub fn analyze(&self) -> MarkovStats {
        // Branching metrics
        let mut total_succ = 0usize;
        let mut weighted_entropy = 0.0f64;
        let mut grand_total = 0i64;
        let mut dead_ends = 0usize;

        for freq in self.freqs.values() {
            let n = freq.len();
            total_succ += n;
            if n == 1 && freq.contains_key(&None) {
                dead_ends += 1;
            }

            let total: i32 = freq.values().sum();
            grand_total += total as i64;

            // H(s) in bits
            let h: f64 = freq
                .values()
                .map(|&c| {
                    let p = c as f64 / total as f64;
                    if p > 0.0 { -p * p.log2() } else { 0.0 }
                })
                .sum();

            // Weight by state frequency
            weighted_entropy += h * total as f64;
        }

        let avg_branching = total_succ as f64 / self.freqs.len() as f64;
        let avg_entropy = weighted_entropy / grand_total as f64;
        let perplexity = avg_entropy.exp2();

        MarkovStats {
            total_states: self.freqs.len(),
            avg_branching,
            avg_entropy,
            perplexity,
            dead_ends,
        }
    }
}

impl Generator for Markov {
    fn generate(&self, rand: &mut dyn Rng, constraints: &dyn Constraints) -> Result<Vec<String>> {
        let mut name = String::new();
        let mut token: &Option<SmolStr> = &None;
        let mut attempt = 0;

        let hint_tokens = if let Some(id) = self.id.as_deref()
            && let Some(constraint) = constraints.get(id)
        {
            self.tokenizer.tokenize(constraint)
        } else {
            Vec::new()
        };

        loop {
            if attempt > MAX_REJECTIONS {
                return Err(Error::MaxRejectionsExceeded);
            }

            let mut hint_tokens = hint_tokens.iter();

            'inner: loop {
                if name.len() >= MAX_LEN {
                    // Prevent infinite loops in degenerate models
                    return Ok(vec![name]);
                }

                let freq = self.freqs.get(token).unwrap();

                // Stop if we hit the cutoff length and there's a valid halt option
                if let Some(target_max) = self.target_max
                    && name.len() >= target_max
                    && freq.contains_key(&None)
                {
                    return Ok(vec![name]);
                }

                // If we're under the target length and there are some valid continuations,
                // exclude the halt option to avoid early termination
                let skip_halt = self.target_min.is_some_and(|target_min| name.len() < target_min)
                    && freq.keys().any(|k| k.is_some());

                let hint_token = hint_tokens.next();

                let candidates = || {
                    freq.iter().filter(move |(k, _)| match k {
                        None => !skip_halt,
                        Some(k) => hint_token.is_none_or(|h| k.starts_with(h)),
                    })
                };

                let total: i32 = candidates().map(|(_, count)| count).sum();

                if total == 0 {
                    // If the constraint leads us to a dead end, reject and try again.
                    attempt += 1;
                    break 'inner;
                }

                let mut roll: i32 = rand.random_range(0..total);

                for (next, count) in candidates() {
                    roll -= count;
                    if roll < 0 {
                        if let Some(next_str) = next {
                            name.push_str(next_str);
                            token = next;
                            break;
                        } else {
                            if self.reject.contains(&name) {
                                attempt += 1;
                                break 'inner;
                            } else {
                                return Ok(vec![name]);
                            }
                        }
                    }
                }

                if token.is_none() {
                    break;
                }
            }

            name.clear();
            token = &None;
        }
    }

    fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }
}
