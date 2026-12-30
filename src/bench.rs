//! `handsfree bench`: how long each part takes on this machine.

use crate::{
    a11y::A11y,
    agent, daemon, dsl,
    eyes::Eyes,
    hypr,
    llm::{Llm, Turn},
    omarchy::config,
    settings::{self, Settings},
};
use anyhow::Result;
use std::{
    hint::black_box,
    time::{Duration, Instant},
};

fn show(what: &str, mut times: Vec<Duration>, note: &str) {
    times.sort();
    let (Some(first), Some(last)) = (times.first(), times.last()) else { return };
    let ms = |d: &Duration| {
        let v = d.as_secs_f64() * 1000.0;
        if v < 0.1 { format!("{:.0} µs", v * 1000.0) } else if v < 10.0 { format!("{v:.2} ms") } else { format!("{v:.0} ms") }
    };
    let range = format!("{} to {}", ms(first), ms(last));
    println!("{what:<44}{:>9}   {range:<20} {note}", ms(&times[times.len() / 2]));
}

fn time(runs: usize, mut work: impl FnMut() -> Result<()>) -> Result<Vec<Duration>> {
    (0..runs)
        .map(|_| {
            let started = Instant::now();
            work()?;
            Ok(started.elapsed())
        })
        .collect()
}

pub async fn run(model: bool) -> Result<()> {
    println!("{:<44}{:>9}   {:<20}", "", "median", "range");
    let mut binds = 0;
    show("Read the Hyprland config", time(20, || { binds = config::read()?.binds.len(); Ok(()) })?, &format!("{binds} shortcuts"));
    let reflex = daemon::read_reflex()?;
    let phrases = ["open the terminal", "go to workspace 3", "take a screenshot", "open youtube and search for rust tutorials", "what's the shortcut to lock the screen"];
    let known = phrases.iter().filter(|p| reflex.plan(p).rest.is_none()).count();
    let mut n = 0;
    show("Work out a known request, no model", time(200, || { n += 1; black_box(reflex.plan(phrases[n % phrases.len()])); Ok(()) })?, &format!("{known} of {} phrases", phrases.len()));
    show("Ask Hyprland something", time(200, || { black_box(hypr::active_window()); Ok(()) })?, "");

    let hands = agent::hands_for(&reflex)?;
    if let Some((x, y)) = hypr::cursor() {
        show("Move the pointer (to where it already is)", time(100, || hands.move_to(x, y))?, "");
    }

    let settings = Settings::load()?;
    let window = hypr::active_window();
    if window.as_ref().is_some_and(|w| settings.is_private(&w.class)) {
        println!("The window in front is private, so reading the screen was skipped.");
    } else {
        let eyes = Eyes::connect()?;
        let mut size = 0;
        show("Capture and shrink the screen", time(20, || { black_box(eyes.look()?); Ok(()) })?, "waits for the next frame");
        let frame = eyes.look()?;
        show("Compress it for the model", time(20, || { size = frame.jpeg()?.len(); Ok(()) })?, &format!("{} KB", size / 1024));
        if let Some(window) = &window {
            let a11y = A11y::default();
            let _ = a11y.controls(window).await;
            let (mut times, mut found) = (vec![], Ok(0));
            for _ in 0..20 {
                let started = Instant::now();
                found = a11y.controls(window).await.map(|c| c.len());
                times.push(started.elapsed());
            }
            match found {
                Ok(n) => show("Read the controls in the active window", times, &format!("{n} in {}", window.class)),
                Err(e) => println!("{:<44}{:>9}   {} ({e:#})", "Read the controls in the active window", "none", window.class),
            }
        }
    }

    if !model {
        println!("\nAdd --model to time {} too. That sends 5 short requests.", settings.model.name);
        return Ok(());
    }
    let took = model_times(&settings.model, agent::system_prompt(&reflex, &settings), 5).await?;
    show("Start a session and get the first action", vec![took.start], "done while you type");
    show("From asking to the first action", took.first, &settings.model.name);
    show("From asking to the whole plan", took.whole, "");
    Ok(())
}

pub struct Took {
    /// Starting a session and getting its first action.
    pub start: Duration,
    pub first: Vec<Duration>,
    pub whole: Vec<Duration>,
}

/// How long a model takes on a small made-up request, asked a few times.
pub async fn model_times(model: &settings::Model, system: String, rounds: u32) -> Result<Took> {
    let started = Instant::now();
    let mut llm = Llm::start(model, system)?;
    let mut took = Took { start: Duration::ZERO, first: vec![], whole: vec![] };
    for n in 0..rounds {
        let text = format!(
            "Request: search the shop for item {n} and open the basket\nWindow: browser \"Shop\" on workspace 1\nControls:\ne1 entry \"Search\"\ne2 button \"Go\"\ne3 link \"Basket\""
        );
        let asked = Instant::now();
        llm.send(Turn { text, jpeg: None }).await?;
        let mut lines = dsl::Lines::default();
        let mut acted = false;
        while let Some(text) = llm.next().await? {
            if !lines.push(&text).is_empty() && !std::mem::replace(&mut acted, true) {
                took.first.push(asked.elapsed());
            }
        }
        took.whole.push(asked.elapsed());
        if n == 0 {
            took.start = started.elapsed();
        }
    }
    Ok(took)
}
