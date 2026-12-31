//! Compares ways of measuring strength on made-up use, to pick the default.
//!
//! Run with `cargo run --release --example choose_decay`.
//!
//! Each simulated year has projects that come and go, a few facts used all
//! year at different rates, and some one-off lookups. A good measure puts the
//! memories that are about to be opened in the hot set at the start of the day.
//! The workload is an assumption, so this can rule out bad choices but it can't
//! show what is best for real use.

#[path = "common/year.rs"]
mod year;

use memory_graph::strength::Policy;
use memory_graph::time::DAY;
use memory_graph::{Label, Use};
use year::{DAYS, year};

const YEARS: u64 = 20;
/// Leaves out the first weeks, when there is little to choose from.
const WARM_UP: i64 = 30;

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
