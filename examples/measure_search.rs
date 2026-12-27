//! How often a search finds the right memory, by words and by meaning.
//!
//! `cargo run --release --features meaning --example measure_search [MODEL FOLDER]`
//!
//! Claude wrote the 40 memories and 60 searches below for this, so it is a
//! small test and not an independent one. The reworded searches were written to
//! share few words with their memory, as someone who half remembers it might.

use memory_graph::{Id, NewMemory, Result, Store};

/// A summary, a body, and a reworded search.
const MEMORIES: [(&str, &str, &str); 40] = [
    (
        "The greenhouse vents open at 26 degrees",
        "Lower settings made the fans cycle.",
        "airflow temperature for the plants",
    ),
    (
        "The backup job runs at 02:00",
        "It was moved because it overlapped the index rebuild.",
        "when is data copied overnight",
    ),
    (
        "Staging listens on port 8443",
        "443 is taken by the old gateway.",
        "test environment address number",
    ),
    (
        "The build cache is cleared on Sundays",
        "The disk filled up in September.",
        "weekly cleanup of compiled files",
    ),
    (
        "Release notes go out on Thursdays",
        "The writer needs the changes by noon the day before.",
        "what day do we publish the changelog",
    ),
    (
        "The router restarts itself every night",
        "The maker's firmware leaks memory.",
        "why does the internet drop in the evening",
    ),
    (
        "The car takes 5W-30 oil",
        "The garage used the wrong grade once.",
        "which lubricant for the engine",
    ),
    (
        "Invoices are sent on the first of the month",
        "The accountant closes the books on the fifth.",
        "billing schedule",
    ),
    (
        "The front door lock sticks when it is cold",
        "A little graphite powder frees it.",
        "trouble getting into the house in winter",
    ),
    (
        "The team meets on Mondays at ten",
        "Remote people join by video.",
        "weekly standup time",
    ),
    (
        "Passwords rotate every ninety days",
        "The auditors asked for it.",
        "how often do credentials change",
    ),
    (
        "The API allows 100 requests a minute",
        "Beyond that it answers 429 for an hour.",
        "rate limit throttling",
    ),
    (
        "The cat is allergic to chicken",
        "Fish and rabbit are fine.",
        "what can't the pet eat",
    ),
    (
        "Photos are stored on the big drive",
        "Two copies, one in another building.",
        "where are the pictures kept",
    ),
    (
        "The heating bill doubled last winter",
        "The boiler valve was stuck open.",
        "expensive gas usage",
    ),
    (
        "Tests must pass before merging",
        "A broken main branch stopped everyone for a day.",
        "rules for accepting a pull request",
    ),
    (
        "The database is Postgres 17",
        "Upgraded for faster vacuuming.",
        "which SQL server version",
    ),
    (
        "The printer only works over a cable",
        "Its wireless card died.",
        "can't print from wifi",
    ),
    (
        "The lease ends in August",
        "Notice has to be given two months ahead.",
        "when does the apartment contract expire",
    ),
    (
        "Logs are kept for thirty days",
        "Longer would need a bigger volume.",
        "retention of diagnostic output",
    ),
    (
        "The blue paint in the hall is called Harbor",
        "Half a tin is left in the shed.",
        "color of the corridor wall",
    ),
    (
        "Alerts go to the on-call phone",
        "Mail was missed twice at night.",
        "who gets paged in an outage",
    ),
    (
        "The bread recipe needs an overnight rise",
        "A shorter one tastes flat.",
        "how long to let the dough rest",
    ),
    (
        "Secrets live in the vault, never in code",
        "A key leaked from a commit once.",
        "where to put API tokens",
    ),
    (
        "The bike's rear tyre goes flat slowly",
        "There is a thorn hole near the valve.",
        "cycle wheel losing air",
    ),
    (
        "The designer prefers comments in the file",
        "Chat messages get lost.",
        "how to give feedback on mockups",
    ),
    (
        "Deploys are frozen in the last week of December",
        "Nobody is around to fix things.",
        "can we ship over the holidays",
    ),
    (
        "The dishwasher drains into the sink pipe",
        "It backs up if the trap is blocked.",
        "water coming up in the kitchen",
    ),
    (
        "The server fan is loud above 60 percent load",
        "Replacement ordered from the maker.",
        "noisy computer when busy",
    ),
    (
        "Customer data stays in the EU region",
        "The contract requires it.",
        "privacy rules for where records are hosted",
    ),
    (
        "The dentist is closed on Wednesdays",
        "The other branch is open then.",
        "appointment for a toothache midweek",
    ),
    (
        "The laptop battery lasts three hours",
        "It was six when new.",
        "how long can I work unplugged",
    ),
    (
        "Python scripts are formatted with ruff",
        "Two formatters fought each other.",
        "code style tool",
    ),
    (
        "The garden tap is off in winter",
        "The pipe burst in 2023.",
        "outdoor water supply freezing",
    ),
    (
        "New hires get a buddy for a month",
        "It halved the questions to the leads.",
        "onboarding for recent employees",
    ),
    (
        "The smoke alarm uses a nine volt battery",
        "It chirps when it is low.",
        "beeping noise from the ceiling",
    ),
    (
        "The search index rebuilds in twenty minutes",
        "New disks made it faster.",
        "time to regenerate lookup tables",
    ),
    (
        "Flights are booked with an aisle seat",
        "Long legs.",
        "plane travel preference",
    ),
    (
        "The mail server rejects files over 25 MB",
        "Share a link for anything larger.",
        "attachment too big",
    ),
    (
        "The coffee machine is descaled monthly",
        "The water here is hard.",
        "maintenance for espresso maker",
    ),
];

/// Searches that use the memory's own words, which should keep working.
const SAME_WORDS: [(usize, &str); 20] = [
    (0, "greenhouse vents"),
    (1, "backup job"),
    (2, "staging port"),
    (3, "build cache"),
    (4, "release notes"),
    (6, "car oil"),
    (8, "front door lock"),
    (10, "passwords rotate"),
    (11, "API requests a minute"),
    (12, "cat allergic"),
    (16, "database Postgres"),
    (17, "printer cable"),
    (18, "lease ends"),
    (19, "logs kept days"),
    (23, "secrets vault"),
    (26, "deploys frozen December"),
    (31, "laptop battery"),
    (32, "ruff formatted"),
    (36, "search index rebuild"),
    (39, "coffee machine descaled"),
];

fn main() -> Result<()> {
    let folder = tempfile::tempdir()?;
    let mut store = Store::open_dir(folder.path())?;
    let mut ids = Vec::new();
    for (summary, body, _) in MEMORIES {
        let new = NewMemory {
            summary: summary.into(),
            body: body.into(),
            source: "made up".into(),
            date: None,
            keywords: vec![],
            pinned: false,
        };
        ids.push(store.save(new)?.id);
    }
    println!(
        "{:<20}{:>16}{:>16}{:>16}{:>16}",
        "", "reworded, 1st", "in first 5", "own words, 1st", "in first 5"
    );
    report("by words", &mut store, &ids)?;
    if let Some(model) = std::env::args().nth(1) {
        with_model(&mut store, model.as_ref())?;
        store.fill_vectors(usize::MAX)?;
        report("words and meaning", &mut store, &ids)?;
    }
    Ok(())
}

fn report(name: &str, store: &mut Store, ids: &[Id]) -> Result<()> {
    let reworded: Vec<(usize, &str)> = MEMORIES
        .iter()
        .enumerate()
        .map(|(i, (.., search))| (i, *search))
        .collect();
    print!("{name:<20}");
    for searches in [&reworded[..], &SAME_WORDS[..]] {
        let (mut first, mut five) = (0, 0);
        for (wanted, search) in searches {
            let hits = store.scan(search, 5)?;
            let place = hits.iter().position(|hit| hit.id == ids[*wanted]);
            first += u32::from(place == Some(0));
            five += u32::from(place.is_some());
        }
        print!(
            "{:>16}{:>16}",
            format!("{first}/{}", searches.len()),
            format!("{five}/{}", searches.len())
        );
    }
    println!();
    Ok(())
}

#[cfg(feature = "meaning")]
fn with_model(store: &mut Store, folder: &std::path::Path) -> Result<()> {
    store.use_model(Box::new(memory_graph::minilm::MiniLm::load(folder)?))
}

#[cfg(not(feature = "meaning"))]
fn with_model(_: &mut Store, _: &std::path::Path) -> Result<()> {
    panic!("build this with --features meaning")
}
