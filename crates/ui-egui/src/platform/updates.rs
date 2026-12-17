//! Help ▸ Check for updates (issue #28): ask for the latest releases, and install the fork's or
//! merge the original PdfCraft's into the fork.
//!
//! The desktop app supplies how to ask ([`PdfCraftApp::update_source`]), how to start the fork's
//! upstream merge ([`PdfCraftApp::sync_trigger`]) and, when it runs from an installed macOS app
//! bundle, how to install ([`PdfCraftApp::update_installer`]), so this crate has no network or
//! process code. Without a source (the web build, tests) the command opens the releases page;
//! without an installer the dialog offers the release page's download.
//!
//! Only the fork's builds are installed: the original PdfCraft's (storytold/pdfcraft) would replace
//! the fork's changes. When the original is ahead of the fork, Update and Restart merges it
//! first: it starts the fork's Sync upstream workflow, which merges the new version into the
//! fork, tests it and releases `<version>-p1`, and starts the installer waiting for that release.
//! The fork also checks once at start, quietly: the dialog opens only when there is something to
//! offer (`check_for_updates_quietly`; the owner's decision for krichelj/pdfcraft).
//!
//! The window is upstream's (`craft::update`'s `UpdateCheckDialog` on the app's dialog host;
//! the owner, 2026-12-17). Upstream's installer behind it is not used: it installs only apps
//! signed by upstream's Apple developer team, and the fork's builds are ad-hoc signed. The fork's
//! earlier window and its PdfCraft Updater helper app are kept on the branch
//! `archive/fork-updater-window`.

use std::sync::Arc;

#[cfg(not(target_arch = "wasm32"))]
use craft::ui::dialog::DialogResult;
#[cfg(not(target_arch = "wasm32"))]
use craft::update::stack_dialogs::{CheckChoice, UpdateCheckDialog};
#[cfg(not(target_arch = "wasm32"))]
use craft::update::updater::Status;

use crate::PdfCraftApp;

/// Where every PdfCraft release is listed: this fork's (krichelj/pdfcraft), whose macOS Apple
/// Silicon builds are the ones this app updates to (CLAUDE.md, fork rules).
pub const RELEASES_PAGE: &str = "https://github.com/krichelj/pdfcraft/releases";

/// Where the original PdfCraft (storytold/pdfcraft) lists its releases. A newer one there is
/// merged into the fork (the merge), never installed over it.
pub const UPSTREAM_RELEASES_PAGE: &str = "https://github.com/storytold/pdfcraft/releases";

/// The fork's Sync upstream workflow, where its Run workflow button is (when the GitHub CLI can't
/// start it from here).
pub const SYNC_WORKFLOW_PAGE: &str = "https://github.com/krichelj/pdfcraft/actions/workflows/sync-upstream.yml";

/// A published release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    /// Its version tag, such as `v0.2.0`.
    pub version: String,
    /// Its page on [`RELEASES_PAGE`] or [`UPSTREAM_RELEASES_PAGE`], where the downloads are.
    pub url: String,
}

/// What a check found: the fork's latest release and the original PdfCraft's, each when its
/// repository answered.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Latest {
    pub fork: Option<Release>,
    pub upstream: Option<Release>,
}

/// What the Updates dialog offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Offer {
    UpToDate,
    /// The fork has a newer release: install it.
    Install(Release),
    /// The original PdfCraft has a version the fork isn't built on yet: merge it into the fork.
    Merge(Release),
}

impl Latest {
    /// What to offer an app at version `current`. The original PdfCraft is ahead when its version
    /// is newer than everything the fork has (the running app and the fork's latest release):
    /// `0.12.0` is ahead of `0.11.0-p2`, `0.11.0` is not (the fork's `-p<N>` builds on it). Then
    /// merging comes first, since the release it produces carries the fork's newer changes too.
    pub fn offer(&self, current: &str) -> Offer {
        let fork_update = self.fork.as_ref().filter(|f| is_newer(&f.version, current));
        let fork_has = fork_update.map_or(current, |f| f.version.as_str());
        match (&self.upstream, fork_update) {
            // Only a full MAJOR.MINOR.PATCH tag: the waiting installer can't wait for a `v0.12`.
            (Some(up), _) if full_version(&up.version) && is_newer(&up.version, fork_has) => Offer::Merge(up.clone()),
            (_, Some(fork)) => Offer::Install(fork.clone()),
            _ => Offer::UpToDate,
        }
    }
}

/// Asks for the latest releases (blocking; it runs on its own thread).
pub type UpdateSource = Arc<dyn Fn() -> Result<Latest, String> + Send + Sync>;

/// What the installer is asked to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Install {
    /// Update and Restart: the fork's release with this tag (`v0.8.0-p1`). The installer
    /// downloads and checks it, waits for this app to quit, puts it in place and opens it.
    Release(String),
    /// The merge: follow the fork's merge of the original PdfCraft's version with this tag
    /// (`v0.12.0`) to the release built on it, then install it. The app keeps running meanwhile.
    /// The installer (packaging/macos/install.sh) outlives this app.
    AfterMerge(String),
}

/// Starts the installer and returns once it has started. After [`Install::Release`] the app quits
/// right away, asking about unsaved work.
pub type UpdateInstaller = Arc<dyn Fn(&Install) -> Result<(), String> + Send + Sync>;

/// Whether an installer is already running: Update and Restart, or the merge's installer
/// waiting for its release. Asked when a check finishes; the dialog then offers no second one.
pub type InstallerBusy = Arc<dyn Fn() -> bool + Send + Sync>;

/// Starts the fork's Sync upstream workflow (blocking; it runs on its own thread). Its error says
/// why it couldn't (no GitHub CLI, not signed in, no network).
pub type SyncTrigger = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

/// Whether release `latest` (a tag such as `v0.2.0`) is newer than version `current` (`0.1.1`).
/// Pre-release and build suffixes are ignored, except the fork's patchlevel `-p<N>`: `0.8.0-p2`
/// is newer than `0.8.0-p1`, which is newer than `0.8.0`. A version that doesn't parse is never
/// newer.
pub fn is_newer(latest: &str, current: &str) -> bool {
    matches!((parse(latest), parse(current)), (Some(l), Some(c)) if l > c)
}

/// Whether `tag` names a full `MAJOR.MINOR.PATCH` version (`v0.12.0`, `0.12.0-p1`), not `v0.12`.
fn full_version(tag: &str) -> bool {
    let core = tag.trim().trim_start_matches(['v', 'V']).split(['+', '-']).next().unwrap_or_default();
    parse(tag).is_some() && core.split('.').count() == 3
}

fn parse(v: &str) -> Option<(u64, u64, u64, u64)> {
    let v = v.trim().trim_start_matches(['v', 'V']);
    let v = v.split('+').next()?;
    let (core, suffix) = v.split_once('-').unwrap_or((v, ""));
    let patchlevel = match suffix.strip_prefix('p') {
        Some(n) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => n.parse::<u64>().ok()?,
        _ => 0,
    };
    let mut parts = core.split('.');
    let mut next = |required: bool| match parts.next() {
        Some(p) => p.parse::<u64>().ok(),
        None if required => None,
        None => Some(0),
    };
    let version = (next(true)?, next(false)?, next(false)?, patchlevel);
    parts.next().is_none().then_some(version)
}

/// Where a check is.
#[derive(Default)]
pub(crate) enum Check {
    #[default]
    Idle,
    #[cfg(not(target_arch = "wasm32"))]
    Running(std::sync::mpsc::Receiver<Result<Latest, String>>),
    Done(Result<Latest, String>),
}

/// Where the merge is.
#[derive(Default)]
pub(crate) enum Merge {
    #[default]
    Idle,
    /// The Sync upstream workflow is being started for this upstream tag.
    #[cfg(not(target_arch = "wasm32"))]
    Starting(String, std::sync::mpsc::Receiver<Result<(), String>>),
    /// Asked for this upstream tag; the error says why the workflow couldn't be started from here.
    Started { upstream: String, trigger_error: Option<String> },
}

#[derive(Default)]
pub(crate) struct Updates {
    pub(crate) check: Check,
    pub(crate) merge: Merge,
    /// The Updates dialog is showing.
    pub(crate) open: bool,
    /// The running check was started at launch: show the dialog only if it finds something.
    pub(crate) quiet: bool,
    /// Why the last start of the installer failed.
    pub(crate) install_error: Option<String>,
    /// An installer is running (asked when the check finished, or started from here since).
    pub(crate) busy: bool,
    /// The window's context, kept by `update_logic` each frame (upstream's app no longer holds
    /// one): background threads repaint through it, and Update and Restart closes the window.
    pub(crate) ctx: Option<egui::Context>,
    /// Whether the open check dialog was made to offer Update and Restart (else Download).
    pub(crate) dialog_installs: Option<bool>,
}

impl Updates {
    /// Whether upstream's startup update prompt is open. The fork offers updates only in its own
    /// dialog, so there is never one; upstream's app.rs asks before it treats a key as the app's.
    #[allow(dead_code)] // called by upstream's app.rs, which the next sync brings in
    pub(crate) fn prompt_open(&self) -> bool {
        false
    }
}

impl PdfCraftApp {
    /// Help ▸ Check for updates: ask for the latest releases and show the outcome.
    pub fn check_for_updates(&mut self) {
        self.start_update_check(false);
    }

    /// At launch: ask for the latest releases, and open the Updates dialog only if there is an
    /// update to install or a version to merge. Errors and "up to date" stay silent. Does
    /// nothing without a source, or when Preferences turned the check at start off (#5737); the
    /// preference is read once, so turning it on later waits for the next start.
    pub fn check_for_updates_quietly(&mut self) {
        if self.update_source.is_some() && self.update_check_at_start {
            self.start_update_check(true);
        }
    }

    fn start_update_check(&mut self, quiet: bool) {
        let Some(source) = self.update_source.clone() else {
            self.open_url(RELEASES_PAGE);
            return;
        };
        #[cfg(not(target_arch = "wasm32"))]
        {
            if !quiet {
                self.updates.open = true;
            }
            if matches!(self.updates.check, Check::Running(_)) {
                // A quiet check already running shows its outcome once someone asked.
                self.updates.quiet &= quiet;
                return;
            }
            self.updates.quiet = quiet;
            self.updates.install_error = None;
            let (tx, rx) = std::sync::mpsc::channel();
            let ctx = self.updates.ctx.clone();
            std::thread::spawn(move || {
                // The receiver may be gone (the app quit): nothing to report to then.
                let _ = tx.send(source());
                if let Some(ctx) = ctx {
                    ctx.request_repaint();
                }
            });
            self.updates.check = Check::Running(rx);
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = source;
            if !quiet {
                self.open_url(RELEASES_PAGE);
            }
        }
    }

    /// Pick up a finished check or merge start (each frame).
    pub(crate) fn poll_updates(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            if let Check::Running(rx) = &self.updates.check {
                let result = match rx.try_recv() {
                    Ok(r) => Some(r),
                    Err(std::sync::mpsc::TryRecvError::Empty) => None,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(Err("the update check stopped unexpectedly".into())),
                };
                if let Some(result) = result {
                    self.updates.busy = self.installer_busy.as_ref().is_some_and(|busy| busy());
                    let offers = result.as_ref().is_ok_and(|l| l.offer(env!("CARGO_PKG_VERSION")) != Offer::UpToDate);
                    if std::mem::take(&mut self.updates.quiet) && offers {
                        self.updates.open = true;
                    }
                    self.updates.check = Check::Done(result);
                }
            }
            if let Merge::Starting(upstream, rx) = &self.updates.merge {
                let result = match rx.try_recv() {
                    Ok(r) => r,
                    Err(std::sync::mpsc::TryRecvError::Empty) => return,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => Err("starting the merge stopped unexpectedly".into()),
                };
                let upstream = upstream.clone();
                self.merge_started(upstream, result.err());
            }
        }
    }

    /// Update and Restart: start the installer for the fork's release `version`, then quit
    /// (asking about unsaved work, like the close button). If the installer can't start, the
    /// dialog says why.
    fn install_update(&mut self, version: &str) {
        let Some(install) = self.update_installer.clone() else { return };
        match install(&Install::Release(version.to_string())) {
            Ok(()) => {
                self.updates.busy = true;
                self.updates.open = false;
                self.updates.install_error = None;
                if let Some(ctx) = &self.updates.ctx {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            Err(e) => self.updates.install_error = Some(e),
        }
    }

    /// The merge: start the fork's Sync upstream workflow for the original PdfCraft's
    /// `upstream` tag (in the background), then the installer that waits for its release.
    fn merge_update(&mut self, upstream: &str) {
        self.updates.install_error = None;
        let Some(trigger) = self.sync_trigger.clone() else {
            self.merge_started(upstream.to_string(), Some("this build can't start the workflow itself".into()));
            return;
        };
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (tx, rx) = std::sync::mpsc::channel();
            let ctx = self.updates.ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(trigger());
                if let Some(ctx) = ctx {
                    ctx.request_repaint();
                }
            });
            self.updates.merge = Merge::Starting(upstream.to_string(), rx);
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = trigger;
            self.merge_started(upstream.to_string(), Some("a browser can't start the workflow".into()));
        }
    }

    /// The workflow was asked for (or couldn't be): start the waiting installer either way, since
    /// the daily sync produces the same release when nobody starts it by hand.
    fn merge_started(&mut self, upstream: String, trigger_error: Option<String>) {
        if let Some(install) = self.update_installer.clone() {
            match install(&Install::AfterMerge(upstream.clone())) {
                Ok(()) => self.updates.busy = true,
                Err(e) => self.updates.install_error = Some(e),
            }
        }
        self.updates.merge = Merge::Started { upstream, trigger_error };
    }
}

/// What upstream's check-result dialog (`craft::update`'s `UpdateCheckDialog`) is told to show.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Shown {
    pub(crate) status: Status,
    /// The release on offer: the fork's to install, or the original PdfCraft's to merge.
    pub(crate) available: Option<Release>,
    /// The install buttons wait: an installer is running, or the merge is being started.
    pub(crate) installing: bool,
    pub(crate) message: Option<String>,
    /// Whether the dialog offers Update and Restart (else Download): a merge needs no installer
    /// here, an install does.
    pub(crate) self_updating: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl Updates {
    /// The dialog's state for an app at version `current`; `can_install` says whether this copy
    /// can install a release itself (an installed macOS app bundle).
    pub(crate) fn shown(&self, current: &str, can_install: bool) -> Shown {
        let plain = |status| Shown { status, available: None, installing: false, message: None, self_updating: true };
        let offer = match &self.check {
            Check::Idle => return plain(Status::Idle),
            Check::Running(_) => return plain(Status::Checking),
            Check::Done(Err(e)) => return plain(Status::Failed(e.clone())),
            Check::Done(Ok(latest)) => latest.offer(current),
        };
        let install_error = self.install_error.as_ref().map(|e| crate::i18n::fmt(tl!("Couldn't start the update: {e}"), &[("e", e)]));
        match offer {
            Offer::UpToDate => plain(Status::UpToDate),
            // One installer at a time: the running one asks before it installs anything.
            Offer::Install(r) if self.busy && can_install => Shown {
                status: Status::Installing,
                available: Some(r),
                installing: true,
                message: Some(
                    tl!("Another update is already in progress or waiting for its release. Its installer asks you before it installs anything.").to_string(),
                ),
                self_updating: true,
            },
            Offer::Install(r) => Shown { status: Status::UpToDate, available: Some(r), installing: false, message: install_error, self_updating: can_install },
            Offer::Merge(r) => match &self.merge {
                Merge::Starting(..) => Shown { status: Status::Installing, available: Some(r), installing: true, message: None, self_updating: true },
                Merge::Started { upstream, trigger_error: Some(e) } if *upstream == r.version => plain(Status::Failed(crate::i18n::fmt(
                    tl!("Couldn't start the merge: {e}. Start the Sync upstream workflow at {page}."),
                    &[("e", e), ("page", SYNC_WORKFLOW_PAGE)],
                ))),
                // The merge runs on the build machines and the installer waits for its release:
                // the app stays usable meanwhile.
                Merge::Started { upstream, trigger_error: None } if *upstream == r.version => match install_error {
                    Some(e) => plain(Status::Failed(e)),
                    None => plain(Status::Installing),
                },
                _ => Shown {
                    status: Status::UpToDate,
                    available: Some(r),
                    installing: false,
                    self_updating: true,
                    message: install_error.or_else(|| {
                        Some(
                            tl!("This is the original PdfCraft's version. Updating merges it into your fork on your build machines and runs the tests; the fork's new release follows.")
                                .to_string(),
                        )
                    }),
                },
            },
        }
    }
}

/// The release as upstream's dialog reads it: its version, and its page for Release Notes.
#[cfg(not(target_arch = "wasm32"))]
fn offered(r: &Release) -> craft::update::Release {
    craft::update::Release {
        tag: r.version.clone(),
        version: craft::update::parse_version(&r.version),
        html_url: r.url.clone(),
        ..Default::default()
    }
}

/// Carries out the answer to the dialog.
#[cfg(not(target_arch = "wasm32"))]
fn answer(app: &mut PdfCraftApp, choice: CheckChoice) {
    let offer = match &app.updates.check {
        Check::Done(Ok(latest)) => latest.offer(env!("CARGO_PKG_VERSION")),
        _ => Offer::UpToDate,
    };
    match (choice, offer) {
        (CheckChoice::CheckNow | CheckChoice::CheckAgain, _) => app.start_update_check(false),
        (CheckChoice::Update, Offer::Install(r)) => app.install_update(&r.version),
        (CheckChoice::Update, Offer::Merge(r)) => app.merge_update(&r.version),
        (CheckChoice::Download, Offer::Install(r) | Offer::Merge(r)) => {
            app.updates.open = false;
            app.open_url(&r.url);
        }
        // Close, and any answer the state no longer offers.
        _ => app.updates.open = false,
    }
}

/// Keeps upstream's check-result dialog on the app's dialog host while the fork's Updates state
/// is open, feeds it, and carries out its answer.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn dialog(app: &mut PdfCraftApp, ctx: &egui::Context) {
    match app.dialogs.take::<UpdateCheckDialog>() {
        Some(DialogResult::Ok(choice)) => answer(app, choice),
        // The dialog host sends Cancel when it closes a dialog from outside (Escape).
        Some(DialogResult::Cancel) => app.updates.open = false,
        _ => {}
    }
    if !app.updates.open {
        if app.dialogs.is_open::<UpdateCheckDialog>() {
            app.dialogs.cancel::<UpdateCheckDialog>(ctx);
            let _ = app.dialogs.take::<UpdateCheckDialog>();
        }
        return;
    }
    let current = env!("CARGO_PKG_VERSION");
    let can_install = app.update_installer.is_some();
    let shown = app.updates.shown(current, can_install);
    // The dialog is told whether it installs only when it is made: a change makes a new one.
    if app.updates.dialog_installs != Some(shown.self_updating) && app.dialogs.is_open::<UpdateCheckDialog>() {
        app.dialogs.cancel::<UpdateCheckDialog>(ctx);
        let _ = app.dialogs.take::<UpdateCheckDialog>();
    }
    if !app.dialogs.is_open::<UpdateCheckDialog>() {
        app.dialogs.open(UpdateCheckDialog::new(current).with_self_updating(shown.self_updating));
        app.updates.dialog_installs = Some(shown.self_updating);
    }
    if let Some(dialog) = app.dialogs.get_mut::<UpdateCheckDialog>() {
        dialog.set_status(shown.status);
        dialog.set_available(shown.available.as_ref().map(offered));
        dialog.set_installing(shown.installing);
        dialog.set_message(shown.message);
    }
}

/// Without `craft::update` the web build has no dialog: its check opens the releases page.
#[cfg(target_arch = "wasm32")]
pub(crate) fn dialog(_app: &mut PdfCraftApp, _ctx: &egui::Context) {}

/// Upstream's API that the fork's own code does not use: added by the sync so upstream's
/// callers compile.
impl PdfCraftApp {
    #[cfg(not(target_arch = "wasm32"))]
    #[allow(dead_code, unused_variables)]
    pub fn set_startup_update_check(&mut self, on: bool) {
        self.startup_check = on;
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[allow(dead_code, unused_variables)]
    pub fn set_update_source(&mut self, source: UpdateSource) {
        Default::default()
    }
}

impl PdfCraftApp {
    /// One frame of the fork's update flow, which the frame loop runs before the rest of its
    /// logic (upstream v0.23.0 calls this hook for its own updater): collect the background
    /// check's answer, then draw the Updates dialog while it is open.
    pub(crate) fn update_logic(&mut self, ctx: &egui::Context) {
        self.updates.ctx = Some(ctx.clone());
        self.poll_updates();
        dialog(self, ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fork(v: &str) -> Release {
        Release { version: v.into(), url: format!("{RELEASES_PAGE}/tag/{v}") }
    }
    fn up(v: &str) -> Release {
        Release { version: v.into(), url: format!("{UPSTREAM_RELEASES_PAGE}/tag/{v}") }
    }
    fn latest(f: Option<&str>, u: Option<&str>) -> Latest {
        Latest { fork: f.map(fork), upstream: u.map(up) }
    }

    #[test]
    fn a_newer_fork_release_is_installed() {
        assert_eq!(latest(Some("v0.11.0-p3"), Some("v0.11.0")).offer("0.11.0-p2"), Offer::Install(fork("v0.11.0-p3")));
        assert_eq!(latest(Some("v0.11.0-p1"), Some("v0.10.0")).offer("0.10.0-p4"), Offer::Install(fork("v0.11.0-p1")));
        assert_eq!(latest(Some("v0.11.0-p3"), None).offer("0.11.0-p2"), Offer::Install(fork("v0.11.0-p3")), "upstream unreachable");
    }

    #[test]
    fn the_original_pdfcraft_ahead_of_the_fork_is_merged_never_installed() {
        // The case that lost the fork's patches: upstream 0.11.0 while the fork was on 0.9.0-p3.
        assert_eq!(latest(Some("v0.9.0-p3"), Some("v0.11.0")).offer("0.9.0-p3"), Offer::Merge(up("v0.11.0")));
        // Even when the fork has a newer release too: the merge's release carries it.
        assert_eq!(latest(Some("v0.11.0-p3"), Some("v0.12.0")).offer("0.11.0-p2"), Offer::Merge(up("v0.12.0")));
        // Numbers, not text: 0.10.0 is ahead of 0.9.9.
        assert_eq!(latest(Some("v0.9.9-p7"), Some("v0.10.0")).offer("0.9.9-p7"), Offer::Merge(up("v0.10.0")));
        // The fork unreachable: compared with the running app.
        assert_eq!(latest(None, Some("v0.12.0")).offer("0.11.0-p2"), Offer::Merge(up("v0.12.0")));
    }

    #[test]
    fn the_fork_built_on_the_same_version_is_not_behind() {
        // The fork's -p<N> builds on the original's X.Y.Z.
        assert_eq!(latest(Some("v0.11.0-p2"), Some("v0.11.0")).offer("0.11.0-p2"), Offer::UpToDate);
        assert_eq!(latest(Some("v0.11.0-p1"), Some("v0.11.0")).offer("0.11.0-p2"), Offer::UpToDate, "an older fork release");
        assert_eq!(latest(Some("v0.11.0-p2"), Some("v0.11.0")).offer("0.11.0-p1"), Offer::Install(fork("v0.11.0-p2")));
        // An app already on a newer base than the fork's latest (a local build) is not behind either.
        assert_eq!(latest(Some("v0.11.0-p2"), Some("v0.12.0")).offer("0.12.0-p1"), Offer::UpToDate);
    }

    #[test]
    fn a_tag_that_is_not_a_version_offers_nothing() {
        assert_eq!(latest(Some("v0.11.0-p2"), Some("nightly")).offer("0.11.0-p2"), Offer::UpToDate);
        // Not MAJOR.MINOR.PATCH: the waiting installer couldn't wait for it, so no merge is offered.
        for short in ["v0.12", "v1", "v0.12.0.1", "v0..1"] {
            assert_eq!(latest(Some("v0.11.0-p2"), Some(short)).offer("0.11.0-p2"), Offer::UpToDate, "{short}");
        }
        assert_eq!(latest(Some("latest"), Some("nightly")).offer("0.11.0-p2"), Offer::UpToDate);
        assert_eq!(latest(None, None).offer("0.11.0-p2"), Offer::UpToDate);
    }
}
