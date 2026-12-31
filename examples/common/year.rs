//! A made-up year of use, for the examples to measure with.
//!
//! It has projects that come and go, a few facts used all year at different
//! rates, and some one-off lookups.

pub const DAYS: i64 = 365;

pub struct Random(pub u64);

impl Random {
    pub fn below(&mut self, limit: u64) -> u64 {
        // splitmix64
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z ^ (z >> 31)) % limit
    }

    /// Lower numbers come up more often, roughly as 1/rank.
    fn favouring_low(&mut self, limit: u64) -> u64 {
        let most = self.below(limit) + 1;
        self.below(most)
    }
}

/// The days each memory was saved (first) and opened, in order.
pub fn year(seed: u64) -> Vec<Vec<i64>> {
    let mut random = Random(seed);
    let mut memories: Vec<Vec<i64>> = Vec::new();
    // Used all year, from every 3 days to every 60.
    for rate in [3, 5, 7, 7, 10, 14, 14, 21, 30, 30, 45, 60] {
        let mut days = vec![0];
        days.extend((1..DAYS).filter(|_| random.below(rate) == 0));
        memories.push(days);
    }
    // A project starts about every 12 days, runs 2 to 8 weeks, and one in three
    // is picked up again later.
    let mut start = 0;
    while start < DAYS {
        let length = 14 + random.below(42) as i64;
        let first = memories.len();
        for _ in 0..25 {
            memories.push(vec![start + random.below(length as u64) as i64]);
        }
        let mut spells = vec![(start, start + length)];
        if random.below(3) == 0 {
            let again = start + length + 30 + random.below(90) as i64;
            spells.push((again, again + 10));
        }
        for (from, to) in spells {
            for day in from..to {
                for _ in 0..random.below(5) {
                    let chosen = first + random.favouring_low(25) as usize;
                    if memories[chosen][0] < day {
                        memories[chosen].push(day);
                    }
                }
            }
        }
        start += 6 + random.below(13) as i64;
    }
    // One-off lookups of anything.
    for day in 0..DAYS {
        let chosen = random.below(memories.len() as u64) as usize;
        if memories[chosen][0] < day {
            memories[chosen].push(day);
        }
    }
    for days in &mut memories {
        days.retain(|day| *day < DAYS);
        days.sort_unstable();
        days.dedup();
    }
    memories.retain(|days| !days.is_empty());
    memories
}
