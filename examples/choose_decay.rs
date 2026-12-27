//! Compares ways of measuring strength on made-up use, to pick the default.
//!
//! Run with `cargo run --release --example choose_decay`.
//!
//! Each simulated year has projects that come and go, a few facts used all
//! year at different rates, and some one-off lookups. A good measure puts the
//! memories that are about to be opened in the hot set at the start of the day.
//! The workload is an assumption, so this can rule out bad choices but it can't
//! show what is best for real use.

use memory_graph::strength::Policy;
use memory_graph::time::DAY;
use memory_graph::{Label, Use};

const DAYS: i64 = 365;
const YEARS: u64 = 20;
/// Leaves out the first weeks, when there is little to choose from.
const WARM_UP: i64 = 30;

struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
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
fn year(seed: u64) -> Vec<Vec<i64>> {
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

type Measure = Box<dyn Fn(&[i64], i64) -> f64>;

fn power(decay: f64) -> Measure {
    let policy = Policy::new(decay, 1.0, 1.0, 0);
    Box::new(move |days, today| {
        let uses: Vec<Use> = days
            .iter()
            .map(|day| Use {
                at: day * DAY,
                session: None,
                label: Label::default(),
            })
            .collect();
        policy.strength(&uses, today * DAY)
    })
}

fn halving(half_life: f64) -> Measure {
    Box::new(move |days, today| {
        days.iter()
            .map(|day| 0.5f64.powf((today - day) as f64 / half_life))
            .sum()
    })
}

fn main() {
    let mut measures: Vec<(String, Measure)> = vec![
        (
            "last use only".into(),
            Box::new(|days, _| *days.last().unwrap() as f64),
        ),
        (
            "number of uses only".into(),
            Box::new(|days, _| days.len() as f64),
        ),
    ];
    for decay in [0.3, 0.5, 0.8, 1.0, 1.2, 1.5, 2.0] {
        measures.push((format!("power, decay {decay}"), power(decay)));
    }
    for half_life in [3.0, 7.0, 14.0, 30.0, 60.0] {
        measures.push((format!("half-life {half_life} days"), halving(half_life)));
    }

    println!(
        "Share of opens that were already in the hot set that morning, {YEARS} simulated years"
    );
    println!("{:<24}{:>10}{:>10}{:>10}", "", "hot 20", "hot 40", "hot 80");
    for (name, measure) in &measures {
        let mut found = [0u32; 3];
        let mut opens = 0u32;
        for seed in 0..YEARS {
            let memories = year(seed);
            for today in WARM_UP..DAYS {
                let mut ranked: Vec<(f64, usize)> = memories
                    .iter()
                    .enumerate()
                    .filter_map(|(i, days)| {
                        let past = &days[..days.partition_point(|day| *day < today)];
                        (!past.is_empty()).then(|| (measure(past, today), i))
                    })
                    .collect();
                ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)));
                for (place, (_, i)) in ranked.iter().enumerate() {
                    if memories[*i].binary_search(&today).is_ok() {
                        opens += 1;
                        for (n, size) in [20, 40, 80].into_iter().enumerate() {
                            found[n] += u32::from(place < size);
                        }
                    }
                }
            }
        }
        print!("{name:<24}");
        for n in found {
            print!("{:>9.1}%", 100.0 * f64::from(n) / f64::from(opens));
        }
        println!();
    }
}
