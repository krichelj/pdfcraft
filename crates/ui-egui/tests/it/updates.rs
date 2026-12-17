//! Help ▸ Check for updates (issue #28), with stand-in release sources (no network).

use std::sync::Arc;

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_ui_egui::PdfCraftApp;
use pdfcraft_ui_egui::settings::import_json;

use crate::support::AppHarness as _;

/// An app on the default host, its update check left to the fork's own source (set by each test).
fn new_app() -> PdfCraftApp {
    let host = Arc::new(craft::host::Host::builder(crate::control::info()).build());
    PdfCraftApp::with_host(host, crate::control::services_asking(None))
}
use pdfcraft_ui_egui::updates::{Install, Latest, Release, SYNC_WORKFLOW_PAGE, SyncTrigger, UpdateInstaller, UpdateSource, is_newer};

fn fork(v: &str) -> Release {
    Release { url: format!("https://github.com/krichelj/pdfcraft/releases/tag/{v}"), version: v.into() }
}

fn upstream(v: &str) -> Release {
    Release { url: format!("https://github.com/storytold/pdfcraft/releases/tag/{v}"), version: v.into() }
}

/// A source whose fork has release `answer` and whose original PdfCraft is not ahead.
fn source(answer: Result<&str, &str>) -> UpdateSource {
    let answer = answer.map(str::to_string).map_err(str::to_string);
    Arc::new(move || answer.clone().map(|v| Latest { fork: Some(fork(&v)), upstream: None }))
}

fn harness(answer: Result<&str, &str>) -> Harness<'static, PdfCraftApp> {
    Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = new_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.update_source = Some(source(answer));
        app
    })
}

/// Run frames until the background check has reported. By what the dialog shows, with the
/// same 30-second deadline as `support::wait_until`, not for a fixed second: under load the
/// check's thread can take longer (#1277).
fn settle(h: &mut Harness<'static, PdfCraftApp>) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        h.run_steps(2);
        if h.query_by_label_contains("Checking for updates").is_none() {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "timed out waiting for the update check");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    h.run_steps(2);
}

#[test]
fn versions_compare_by_number() {
    assert!(is_newer("v0.2.0", "0.1.1"));
    assert!(is_newer("v0.1.10", "0.1.9"));
    assert!(is_newer("1", "0.9.9"));
    assert!(!is_newer("v0.1.1", "0.1.1"));
    assert!(!is_newer("v0.1.0", "0.1.1"));
    assert!(!is_newer("v0.1.1-beta.2", "0.1.1"), "suffixes are ignored");
    assert!(!is_newer("nightly", "0.1.1"), "a tag that isn't a version is never newer");
    assert!(!is_newer("v1.2.3.4", "0.1.1"));
    assert!(!is_newer("v99999999999999999999.0.0", "0.1.1"), "out of range");
    // The fork's patchlevel `-p<N>` counts; other suffixes still don't.
    assert!(is_newer("v0.8.0-p2", "0.8.0-p1"));
    assert!(is_newer("v0.8.0-p10", "0.8.0-p9"));
    assert!(is_newer("v0.8.0-p1", "0.8.0"));
    assert!(is_newer("v0.9.0", "0.8.0-p7"));
    assert!(!is_newer("v0.8.0-p1", "0.8.0-p1"));
    assert!(!is_newer("v0.8.0", "0.8.0-p1"));
    assert!(!is_newer("v0.8.0-preview", "0.8.0"), "not a patchlevel");
    assert!(!is_newer("v0.8.0-p99999999999999999999", "0.8.0"), "patchlevel out of range");
}

#[test]
fn a_newer_release_is_offered_for_download() {
    let mut h = harness(Ok("v99.0.0"));
    h.execute("help.check_updates");
    settle(&mut h);
    h.get_by_label_contains("PdfCraft 99.0.0 is available");
    h.get_by_label_contains("Cannot auto-update this installation type");
    h.get_by_label("Release Notes");
    h.get_by_label("Download");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label_contains("is available").is_none(), "Escape closes the dialog");
}

#[test]
fn an_up_to_date_or_failed_check_says_so() {
    let mut h = harness(Ok(concat!("v", env!("CARGO_PKG_VERSION"))));
    h.execute("help.check_updates");
    settle(&mut h);
    h.get_by_label_contains("is the newest version");
    assert!(h.query_by_label("Download").is_none());

    let mut h = harness(Err("couldn't reach GitHub"));
    h.execute("help.check_updates");
    settle(&mut h);
    h.get_by_label_contains("The update check failed");
    h.get_by_label_contains("couldn't reach GitHub");
    h.get_by_label("Check Again");
}

#[test]
fn nothing_is_asked_until_the_user_checks() {
    // The app model never checks by itself: the desktop app asks once at launch, through
    // `check_for_updates_quietly`, and otherwise only the command asks.
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = calls.clone();
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = new_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        // Settings from a build that had the startup option are ignored.
        app.apply_settings(&import_json(r#"{"check_updates_at_start": true}"#).0);
        let counted = counted.clone();
        app.update_source = Some(Arc::new(move || {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(Latest { fork: Some(fork("v99.0.0")), upstream: None })
        }));
        app
    });
    settle(&mut h);
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert!(h.query_by_label_contains("is available").is_none());
    h.execute("help.check_updates");
    settle(&mut h);
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    h.get_by_label_contains("PdfCraft 99.0.0 is available");
}

/// The desktop app's start: `settings` restored, then the quiet check at launch, as `main` does it.
/// Returns the count of what the source was asked.
fn started_with(settings: &'static str) -> (Harness<'static, PdfCraftApp>, Arc<std::sync::atomic::AtomicUsize>) {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = calls.clone();
    let h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = new_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.apply_settings(&import_json(settings).0);
        let counted = counted.clone();
        app.update_source = Some(Arc::new(move || {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(Latest { fork: Some(fork("v99.0.0")), upstream: None })
        }));
        app.check_for_updates_quietly();
        app
    });
    (h, calls)
}

/// Run frames for `time`, or until the source has been asked. The quiet check shows nothing while
/// it runs, so `settle` can't wait for it.
fn run_until_asked(h: &mut Harness<'static, PdfCraftApp>, calls: &std::sync::atomic::AtomicUsize, time: std::time::Duration) {
    let deadline = std::time::Instant::now() + time;
    while calls.load(std::sync::atomic::Ordering::SeqCst) == 0 && std::time::Instant::now() < deadline {
        h.run_steps(2);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn the_preference_keeps_the_check_at_start_from_reaching_the_network() {
    use std::sync::atomic::Ordering::SeqCst;
    assert!(new_app().update_check_at_start, "on by default");

    // The same start with the preference left on does ask, so a count of none below means
    // the preference held the check back and not that it hadn't run yet.
    let (mut h, calls) = started_with("{}");
    run_until_asked(&mut h, &calls, std::time::Duration::from_secs(30));
    assert_eq!(calls.load(SeqCst), 1, "on, the app asks at start");

    let (mut h, calls) = started_with(r#"{"update_check_at_start": false}"#);
    run_until_asked(&mut h, &calls, std::time::Duration::from_millis(500));
    assert_eq!(calls.load(SeqCst), 0, "nothing is asked at start");

    let mut restarted = new_app();
    restarted.apply_settings(&h.state().settings_snapshot());
    assert!(!restarted.update_check_at_start, "the choice is kept");

    // Help ▸ Check for updates still asks.
    h.execute("help.check_updates");
    settle(&mut h);
    assert_eq!(calls.load(SeqCst), 1);
    h.get_by_label_contains("PdfCraft 99.0.0 is available");
}

/// The setting is about starting: turning it on asks nothing until the next start.
#[test]
fn turning_the_check_at_start_on_waits_for_the_next_start() {
    use std::sync::atomic::Ordering::SeqCst;
    let (mut h, calls) = started_with(r#"{"update_check_at_start": false}"#);
    h.run_steps(3);
    h.state_mut().set_option(&egui::Context::default(), "update_check_at_start", "true").unwrap();
    run_until_asked(&mut h, &calls, std::time::Duration::from_millis(500));
    assert_eq!(calls.load(SeqCst), 0, "nothing is asked this session");
}

#[test]
fn preferences_turn_the_check_at_start_off() {
    let (mut h, calls) = started_with(r#"{"update_check_at_start": true}"#);
    // The check at start offers the release in a dialog over the app: answer it first.
    run_until_asked(&mut h, &calls, std::time::Duration::from_secs(30));
    until_shown(&mut h, "PdfCraft 99.0.0 is available");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    h.execute("app.preferences");
    h.run_steps(3);
    h.get_by_label("Check for updates when PdfCraft starts").click();
    h.run_steps(3);
    assert!(!h.state().update_check_at_start);
    // The control channel's option, as an agent sets it.
    h.state_mut().set_option(&egui::Context::default(), "update_check_at_start", "true").unwrap();
    assert!(h.state().update_check_at_start);
    assert!(h.state_mut().set_option(&egui::Context::default(), "update_check_at_start", "maybe").is_err());
}

#[test]
fn settings_from_the_old_opt_in_leave_the_check_at_start_on() {
    let mut app = new_app();
    app.apply_settings(&import_json(r#"{"check_updates_at_start": false}"#).0);
    assert!(app.update_check_at_start, "a key of the removed option decides nothing");
}

/// An installer stand-in: records what it was asked to do and answers `answer`.
fn installer(answer: Result<(), &str>) -> (UpdateInstaller, Arc<std::sync::Mutex<Vec<Install>>>) {
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = asked.clone();
    let answer = answer.map_err(str::to_string);
    let install: UpdateInstaller = Arc::new(move |what: &Install| {
        log.lock().unwrap().push(what.clone());
        answer.clone()
    });
    (install, asked)
}

fn harness_with(answer: Result<&str, &str>, install: Option<UpdateInstaller>) -> Harness<'static, PdfCraftApp> {
    Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = new_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.update_source = Some(source(answer));
        app.update_installer = install;
        app
    })
}

fn closing(h: &Harness<'static, PdfCraftApp>) -> bool {
    h.output().viewport_output.values().any(|v| v.commands.iter().any(|c| matches!(c, egui::ViewportCommand::Close)))
}

/// Run the frames that carry a click to its answer (the dialog host hands the answer over on
/// the frame after the click), and say whether any of them asked the window to close.
fn answered(h: &mut Harness<'static, PdfCraftApp>) -> bool {
    let mut closed = false;
    for _ in 0..4 {
        h.step();
        closed |= closing(h);
    }
    closed
}

#[test]
fn a_newer_release_is_installed_and_the_app_quits_to_relaunch() {
    let (install, asked) = installer(Ok(()));
    let mut h = harness_with(Ok("v99.0.0"), Some(install));
    h.execute("help.check_updates");
    settle(&mut h);
    h.get_by_label_contains("PdfCraft 99.0.0 is available");
    assert!(h.query_by_label("Download").is_none(), "an installable update isn't sent to the browser");
    assert!(h.query_by_label_contains("Cannot auto-update").is_none(), "this copy installs it itself");
    h.get_by_label("Update and Restart").click();
    let closed = answered(&mut h);
    assert_eq!(*asked.lock().unwrap(), [Install::Release("v99.0.0".into())], "the installer gets the release tag");
    assert!(closed, "then the app quits, asking about unsaved work like the close button");
    h.run_steps(2);
    assert!(h.query_by_label_contains("is available").is_none(), "and the dialog is gone");
}

#[test]
fn an_installer_that_cannot_start_says_why_and_the_app_stays() {
    let (install, asked) = installer(Err("couldn't open the log"));
    let mut h = harness_with(Ok("v99.0.0"), Some(install));
    h.execute("help.check_updates");
    settle(&mut h);
    h.get_by_label("Update and Restart").click();
    let closed = answered(&mut h);
    assert_eq!(asked.lock().unwrap().len(), 1);
    assert!(!closed, "nothing to relaunch into: the app keeps running");
    h.run_steps(2);
    h.get_by_label_contains("Couldn't start the update: couldn't open the log");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label_contains("is available").is_none());
}

#[test]
fn no_second_installer_is_offered_while_one_runs() {
    // the merge's installer is waiting for its release (it holds the installers' lock):
    // the fork's release appearing must not start Update and Restart beside it.
    let (install, asked) = installer(Ok(()));
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = new_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.update_source = Some(source(Ok("v99.0.0")));
        app.update_installer = Some(install);
        app.installer_busy = Some(Arc::new(|| true));
        app
    });
    h.execute("help.check_updates");
    settle(&mut h);
    h.get_by_label_contains("Another update is already in progress or waiting for its release");
    // The button waits for the running installer: a click on it starts nothing.
    h.get_by_label("Update and Restart").click();
    h.run_steps(4);
    assert!(asked.lock().unwrap().is_empty());
    // Once nothing runs, the next check offers the install again.
    h.state_mut().installer_busy = Some(Arc::new(|| false));
    h.execute("help.check_updates");
    settle(&mut h);
    h.get_by_label("Update and Restart").click();
    h.run_steps(4);
    assert_eq!(asked.lock().unwrap().len(), 1, "now it starts");
}

#[test]
fn an_up_to_date_app_offers_nothing_to_install() {
    let (install, asked) = installer(Ok(()));
    let mut h = harness_with(Ok(concat!("v", env!("CARGO_PKG_VERSION"))), Some(install));
    h.execute("help.check_updates");
    settle(&mut h);
    h.get_by_label_contains("is the newest version");
    assert!(h.query_by_label("Update and Restart").is_none());
    assert!(asked.lock().unwrap().is_empty());
}

/// Run frames until `source` has answered `calls` times, then a few more so the answer is read.
fn until_asked(h: &mut Harness<'static, PdfCraftApp>, calls: &std::sync::atomic::AtomicUsize, n: usize) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while calls.load(std::sync::atomic::Ordering::SeqCst) < n {
        assert!(std::time::Instant::now() < deadline, "timed out waiting for the update check");
        h.run_steps(1);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    h.run_steps(4);
}

#[test]
fn the_launch_check_is_silent_unless_a_newer_release_exists() {
    for (latest, shown) in [(concat!("v", env!("CARGO_PKG_VERSION")), false), ("v0.0.1", false), ("v99.0.0", true)] {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = calls.clone();
        let latest = latest.to_string();
        let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
            crate::support::install_runtime(&cc.egui_ctx);
            let mut app = new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.update_source = Some(Arc::new(move || {
                let r = Ok(Latest { fork: Some(fork(&latest)), upstream: None });
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                r
            }));
            app.check_for_updates_quietly();
            app
        });
        until_asked(&mut h, &calls, 1);
        assert_eq!(h.query_by_label_contains("is available").is_some(), shown, "newer: {shown}");
        assert!(h.query_by_label_contains("is the newest version").is_none(), "an up-to-date app says nothing at launch");
    }
    // A failed launch check says nothing either.
    let mut h = harness(Err("couldn't reach GitHub"));
    h.state_mut().check_for_updates_quietly();
    h.run_steps(20);
    std::thread::sleep(std::time::Duration::from_millis(50));
    h.run_steps(4);
    assert!(h.query_by_label_contains("The update check failed").is_none());
}

/// A trigger stand-in: counts the times it was asked and answers `answer`.
fn trigger(answer: Result<(), &str>) -> (SyncTrigger, Arc<std::sync::atomic::AtomicUsize>) {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = calls.clone();
    let answer = answer.map_err(str::to_string);
    let t: SyncTrigger = Arc::new(move || {
        counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        answer.clone()
    });
    (t, calls)
}

/// The original PdfCraft at v99.0.0 while the fork's latest is this app's own version.
fn upstream_ahead(install: Option<UpdateInstaller>, sync: Option<SyncTrigger>) -> Harness<'static, PdfCraftApp> {
    Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = new_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.update_source =
            Some(Arc::new(|| Ok(Latest { fork: Some(fork(concat!("v", env!("CARGO_PKG_VERSION")))), upstream: Some(upstream("v99.0.0")) })));
        app.update_installer = install;
        app.sync_trigger = sync;
        app
    })
}

/// Run frames until the dialog shows `label`.
fn until_shown(h: &mut Harness<'static, PdfCraftApp>, label: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while h.query_by_label_contains(label).is_none() {
        assert!(std::time::Instant::now() < deadline, "timed out waiting for {label:?}");
        h.run_steps(1);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn a_newer_original_pdfcraft_is_merged_into_the_fork_never_installed() {
    let (install, asked) = installer(Ok(()));
    let (sync, calls) = trigger(Ok(()));
    let mut h = upstream_ahead(Some(install), Some(sync));
    h.execute("help.check_updates");
    settle(&mut h);
    h.get_by_label_contains("PdfCraft 99.0.0 is available");
    h.get_by_label_contains("This is the original PdfCraft's version. Updating merges it into your fork");
    // The original's build is never offered: installing it would drop the fork's changes.
    assert!(h.query_by_label("Download").is_none());
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0, "nothing starts before the click");
    let shots = std::env::var("PDFCRAFT_UPDATE_SHOTS").ok();
    if let Some(dir) = &shots {
        h.render().unwrap().save(std::path::Path::new(dir).join("merge-offered.png")).unwrap();
    }
    h.get_by_label("Update and Restart").click();
    until_shown(&mut h, "Installing");
    // The workflow is started on its own thread; the installer follows once it has answered.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while asked.lock().unwrap().is_empty() {
        assert!(std::time::Instant::now() < deadline, "timed out waiting for the merge to start");
        h.run_steps(1);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1, "the Sync upstream workflow is started once");
    assert_eq!(*asked.lock().unwrap(), [Install::AfterMerge("v99.0.0".into())], "then the installer waits for its release");
    h.run_steps(3);
    if let Some(dir) = &shots {
        h.render().unwrap().save(std::path::Path::new(dir).join("merge-started.png")).unwrap();
    }
    assert!(!closing(&h), "the app keeps running while the fork's release is made");
    assert!(h.query_by_label("Update and Restart").is_none(), "not offered twice");
    h.get_by_label("OK").click();
    h.run_steps(3);
    assert!(h.query_by_label_contains("Installing").is_none());
}

#[test]
fn a_merge_that_cannot_start_here_offers_the_workflow_page_and_still_waits() {
    let (install, asked) = installer(Ok(()));
    let (sync, calls) = trigger(Err("the GitHub CLI (gh) isn't installed"));
    let mut h = upstream_ahead(Some(install), Some(sync));
    h.execute("help.check_updates");
    settle(&mut h);
    h.get_by_label("Update and Restart").click();
    until_shown(&mut h, "Couldn't start the merge: the GitHub CLI (gh) isn't installed");
    h.get_by_label_contains(SYNC_WORKFLOW_PAGE);
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    // The daily sync makes the same release: the installer waits for it anyway.
    assert_eq!(*asked.lock().unwrap(), [Install::AfterMerge("v99.0.0".into())]);
    assert!(!closing(&h));
    h.get_by_label("OK").click();
    h.run_steps(3);
    assert!(h.query_by_label_contains("Couldn't start the merge").is_none(), "OK closes the dialog");
}

#[test]
fn a_waiting_installer_that_cannot_start_says_why() {
    let (install, _) = installer(Err("couldn't open the log"));
    let (sync, _) = trigger(Ok(()));
    let mut h = upstream_ahead(Some(install), Some(sync));
    h.execute("help.check_updates");
    settle(&mut h);
    h.get_by_label("Update and Restart").click();
    until_shown(&mut h, "Couldn't start the update: couldn't open the log");
}

#[test]
fn the_launch_check_opens_the_dialog_when_the_original_is_ahead() {
    let (sync, calls) = trigger(Ok(()));
    let mut h = upstream_ahead(None, Some(sync));
    h.state_mut().check_for_updates_quietly();
    until_shown(&mut h, "PdfCraft 99.0.0 is available");
    h.get_by_label("Update and Restart");
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0, "asking is not merging");
}
