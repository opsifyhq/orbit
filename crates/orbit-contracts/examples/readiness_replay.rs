//! Replay private samples from scripts/incident on stdin. Only counts leave
//! the process. This tests the detector, not admission, dispatch or recovery.
use orbit_contracts::operations::readiness::{Readiness, Window};
use serde::Deserialize;
use std::io::{self, BufRead};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Sample {
    uid: String,
    sibling: String,
    generation: u64,
    observed_generation: u64,
    available: u32,
    sibling_available: u32,
    at: i64,
}

fn main() -> Result<(), &'static str> {
    let mut previous: Option<Window> = None;
    let mut identity = None;
    let mut samples = 0;
    let mut alerts = 0;
    for line in io::stdin().lock().lines() {
        let row: Sample = serde_json::from_str(&line.map_err(|_| "read failed")?)
            .map_err(|_| "invalid sample")?;
        let key = (row.uid, row.sibling);
        if key.0.is_empty()
            || key.1.is_empty()
            || key.0 == key.1
            || row.sibling_available != 2
            || identity.as_ref().is_some_and(|id| id != &key)
        {
            return Err("target or control changed");
        }
        identity = Some(key);
        if previous.is_some_and(|w| !w.contiguous(row.at) || w.at == row.at) {
            return Err("discontinuous trace");
        }
        let counts = Readiness {
            generation: row.generation,
            observed_generation: row.observed_generation,
            desired: 2,
            available: row.available,
        };
        let window = Window::sample(previous, counts, row.at).ok_or("incomplete coverage")?;
        if window.sustained() && !previous.is_some_and(Window::sustained) {
            alerts += 1;
        }
        previous = Some(window);
        samples += 1;
    }
    if samples == 0 {
        return Err("empty trace");
    }
    println!("samples={samples} sustained_failures={alerts}");
    Ok(())
}
