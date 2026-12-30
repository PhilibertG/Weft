//! CLI du moteur macOS, pendant de weft-windows.

use std::io;
use std::path::Path;
use std::process::ExitCode;

use weft_core::macos::runtime::PINNED_DARLING;
use weft_core::macos::{MacosEngine, MacosRoot};

const USAGE: &str =
    "usage: weft-macos <runtime status|runtime fetch|install <fichier.dmg>|list|run <app>|remove <app>>";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("weft-macos : {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[&str]) -> io::Result<()> {
    let root = MacosRoot::open_default().ok_or_else(|| io::Error::other("HOME introuvable"))?;
    let engine = MacosEngine::new(root);
    match args {
        ["runtime", "status"] => {
            let state = if engine.runtime().ready() { "prêt" } else { "absent" };
            println!("Darling {PINNED_DARLING} : {state}");
        }
        ["runtime", "fetch"] => engine.runtime().fetch(|m| println!("{m}"))?,
        ["install", file] => {
            let app = engine.install(Path::new(file), |m| println!("{m}"))?;
            println!("OK : « {} » (slug {}), visible dans le launcher.", app.manifest.name, app.slug);
        }
        ["list"] => {
            for app in engine.store().list() {
                println!("{:<24} {:<40} [{}]", app.slug, app.manifest.name, app.manifest.created);
            }
        }
        ["run", slug] => engine.launch(slug)?,
        ["remove", slug] => {
            engine.remove(slug)?;
            println!("{slug} supprimée (environnement compris).");
        }
        _ => return Err(io::Error::other(USAGE)),
    }
    Ok(())
}
