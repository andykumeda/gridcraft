//! One background check at startup (and on Help ▸ Check for Updates…) and the modal prompt that
//! offers the new release: Update and Restart (direct self-update), Download or Later. The flow
//! itself is `craft_update::updater::Updater`; its dialogs run on the app's
//! [`DialogHost`](craft_ui::dialog::DialogHost).

use craft_ui::dialog::DialogResult;
use craft_update::stack_dialogs::{CheckChoice, UpdateCheckDialog};
use craft_update::updater::{Action, Status, Updater};

use crate::SheetApp;

const VERSION: &str = env!("CARGO_PKG_VERSION");

pub(crate) struct Runtime {
    updater: Updater,
    disabled: bool,
    /// The check at start was asked for; `tick` starts it with the context.
    startup: bool,
    /// Help ▸ Check for Updates… was chosen; the next `tick` starts it.
    manual: bool,
}

impl Default for Runtime {
    fn default() -> Self {
        Self { updater: Updater::new(&crate::UPDATE_APP, VERSION), disabled: false, startup: false, manual: false }
    }
}

impl SheetApp {
    /// Externally managed packages must not install a different app build over themselves.
    pub fn disable_updates(&mut self) {
        self.updates_rt.disabled = true;
        self.updates_rt.startup = false;
        self.updates_rt.manual = false;
    }
}

/// Ask for a check; the next frame's `tick` starts it. A manual one reports every outcome.
pub(crate) fn start(app: &mut SheetApp, manual: bool) {
    if app.updates_rt.disabled {
        if manual {
            app.message =
                Some(("GridCraft".into(), "Software updates are disabled for this launch. Use ArtCraft Launcher to update this app.".into()));
        }
        return;
    }
    if manual {
        app.updates_rt.manual = true;
    } else {
        app.updates_rt.startup = true;
    }
}

pub(crate) fn tick(app: &mut SheetApp, ctx: &egui::Context) {
    let rt = &mut app.updates_rt;
    if rt.disabled {
        return;
    }
    if std::mem::take(&mut rt.manual) {
        rt.updater.check_now();
    } else if rt.startup {
        rt.updater.check_at_start();
    }
    rt.updater.tick(ctx);
}

/// Starts the helper of a ready update; it installs once the process has exited.
pub(crate) fn start_pending_update(app: &mut SheetApp) {
    app.updates_rt.updater.start_pending_update();
}

/// Whether the check result window shows: for every status but idle (a requested check, and the
/// first start after an update, which reports that it installed or why it failed), and never
/// over the startup prompt.
fn result_window_shows(status: &Status, prompt_open: bool) -> bool {
    !prompt_open && !matches!(status, Status::Idle)
}

/// One frame of the update flow, before the dialog host runs: answers the result dialog closed in
/// the last pass, drives the startup prompt, and keeps the result dialog open and current while the
/// updater has something to report.
fn can_restart(app: &SheetApp) -> bool {
    !app.session.documents().iter().any(|d| d.is_dirty()) && crate::assistant::restart_safe(app)
}

pub(crate) fn show(app: &mut SheetApp, ctx: &egui::Context) {
    if app.updates_rt.disabled {
        return;
    }
    // The helper is scheduled before close: workbook edits and in-flight assistant input/turns must both be safe.
    let clean = can_restart(app);
    // Answered before the dialog is kept open below, so a dismissed outcome does not open again at once.
    match app.framework_dialogs.take::<UpdateCheckDialog>() {
        Some(DialogResult::Ok(CheckChoice::CheckNow | CheckChoice::CheckAgain)) => app.updates_rt.manual = true,
        // The next `run` asks the window to close once nothing is unsaved.
        Some(DialogResult::Ok(CheckChoice::RestartToUpdate)) => app.updates_rt.updater.restart_to_update(),
        Some(DialogResult::Ok(CheckChoice::Update)) => {
            app.updates_rt.updater.request_install(clean);
        }
        Some(DialogResult::Ok(CheckChoice::Download)) => open_url(app, &crate::UPDATE_APP.releases_url()),
        // Closing the dialog dismisses the outcome it showed.
        Some(_) => app.updates_rt.updater.dismiss_status(),
        None => {}
    }
    match app.updates_rt.updater.run(&mut app.framework_dialogs, clean) {
        Action::OpenUrl(url) => open_url(app, &url),
        // Quit closes every workbook window. The install helper starts once the app exits.
        Action::Close => app.request_quit(ctx),
        _ => {}
    }
    let updater = &app.updates_rt.updater;
    let shows = result_window_shows(updater.status(), updater.prompt_open());
    let (status, installing, message) = (updater.status().clone(), updater.is_installing(), updater.status_message());
    let dialogs = &mut app.framework_dialogs;
    if shows && !dialogs.is_open::<UpdateCheckDialog>() {
        dialogs.open(UpdateCheckDialog::new(VERSION));
    } else if !shows && dialogs.is_open::<UpdateCheckDialog>() {
        dialogs.cancel::<UpdateCheckDialog>(ctx);
    }
    if let Some(dialog) = dialogs.get_mut::<UpdateCheckDialog>() {
        dialog.set_status(status);
        dialog.set_installing(installing);
        dialog.set_message(message);
    }
}

fn open_url(app: &SheetApp, url: &str) {
    if let Some(open) = &app.services.open_url {
        open(url);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn enabling_assistant_blocks_startup_and_manual_updates() {
        let mut app = SheetApp::new(gridcraft_engine::Session::new(), Default::default());
        assert!(!app.updates_rt.disabled);
        start(&mut app, false);
        start(&mut app, true);
        assert!(app.updates_rt.startup && app.updates_rt.manual);
        app.enable_shared_assistant();
        assert!(app.updates_rt.disabled);
        assert!(!app.updates_rt.startup && !app.updates_rt.manual);
        start(&mut app, false);
        start(&mut app, true);
        let ctx = egui::Context::default();
        tick(&mut app, &ctx);
        show(&mut app, &ctx);
        assert!(!app.updates_rt.startup && !app.updates_rt.manual);
        assert!(matches!(app.updates_rt.updater.status(), Status::Idle));
        assert!(
            app.message
                .as_ref()
                .is_some_and(|(_, text)| { text.contains("disabled") && text.contains("ArtCraft Launcher") && !text.contains("Preview") })
        );
    }

    #[test]
    fn app_restart_requires_idle_assistant_and_clean_workbooks() {
        let mut app = SheetApp::new(gridcraft_engine::Session::new(), Default::default());
        assert!(can_restart(&app));
        app.assistant.widget.busy = true;
        assert!(!can_restart(&app), "a clean workbook does not permit interrupting a chat");
        app.assistant.widget.busy = false;
        app.assistant.widget.settings.busy = true;
        assert!(!can_restart(&app), "assistant credential/settings work must finish");
        app.assistant.widget.settings.busy = false;
        assert!(can_restart(&app));
        app.session.new_workbook();
        app.run("cell.set", serde_json::json!({"cell":"A1","input":"synthetic unsaved edit"})).unwrap();
        assert!(!can_restart(&app), "the existing workbook safeguard remains in force");
    }

    #[test]
    fn result_window_shows_every_status_but_idle() {
        let shown = [
            Status::Checking,
            Status::UpToDate,
            Status::Failed("no network".into()),
            Status::Installing,
            Status::Ready,
            Status::Managed,
            Status::Updated("0.2.0".into()),
            Status::InstallFailed("disk full".into()),
        ];
        for status in &shown {
            assert!(result_window_shows(status, false), "{status:?}");
            assert!(!result_window_shows(status, true), "{status:?} over the prompt");
        }
        assert!(!result_window_shows(&Status::Idle, false));
    }
}
