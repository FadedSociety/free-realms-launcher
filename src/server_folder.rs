use super::*;
use osfr_launcher::local::location;

#[cfg(windows)]
fn browse() -> Result<Option<String>, String> {
    use windows::{
        Win32::{
            Foundation::ERROR_CANCELLED,
            System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance,
                CoInitializeEx, CoTaskMemFree, CoUninitialize},
            UI::{Input::KeyboardAndMouse::GetActiveWindow, Shell::{FileOpenDialog, IFileOpenDialog,
                FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, SIGDN_FILESYSPATH}},
        },
        core::{Result as WinResult, w},
    };
    // SAFETY: the modal dialog and its owner stay on this UI thread. Release
    // the Shell string and all COM objects before balancing CoInitializeEx.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().map_err(|e| e.to_string())?;
        let picked = (|| -> WinResult<Option<String>> {
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            dialog.SetOptions(dialog.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)?;
            dialog.SetTitle(w!("Choose the server folder or its parent"))?;
            if let Err(e) = dialog.Show(Some(GetActiveWindow())) {
                if e.code() == ERROR_CANCELLED.to_hresult() {
                    return Ok(None);
                }
                return Err(e);
            }
            let path = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let value = path.to_string();
            CoTaskMemFree(Some(path.0.cast()));
            Ok(Some(value?))
        })();
        CoUninitialize();
        picked.map_err(|e| format!("Could not open Browse. Paste the path instead. {e}"))
    }
}

impl Launcher {
    pub(super) fn server_root(&self) -> Option<&Path> {
        self.server_override.as_deref().or(self.launcher_dir.as_deref())
    }

    pub(super) fn server_installed(&self) -> bool {
        self.server_root().is_some_and(|r| LocalSettings::packaged(r).missing().is_empty())
    }

    pub(super) fn server_available(&mut self) -> bool {
        if self.server_override.as_deref().is_some_and(|root| !location::available(root)) {
            self.message = "Server folder unavailable. Reconnect the drive or choose your existing server in Settings.".into();
            return false;
        }
        true
    }

    fn begin_server_change(&mut self) {
        if self.screenshot.is_some() || !self.idle_for_launcher_update() || self.update_installing()
            || self.server_change.is_some() {
            return;
        }
        let Some(current) = self.server_root().map(Path::to_owned) else { return };
        let custom = self.server_override.is_some();
        let input = PathBuf::from(self.server_input.trim().trim_matches('"'));
        let client = PathBuf::from(self.client.trim());
        let (send, result) = mpsc::channel();
        self.server_change = Some(result);
        std::thread::spawn(move || {
            let _ = send.send(location::prepare(&current, &input, &client, custom));
        });
    }

    pub(super) fn server_folder_ui(&mut self, ui: &mut egui::Ui) {
        let ready = self.idle_for_launcher_update() && !self.update_installing();
        ui.horizontal(|ui| {
            let size = Vec2::new(100.0, 40.0);
            let width = (ui.available_width() - 2.0 * (size.x + ui.spacing().item_spacing.x)).max(80.0);
            let field = theme::text_field(ui, &self.art, &mut self.server_input,
                "Default: AppData / FreeRealmsExpanded / server", Vec2::new(width, 40.0), 32768);
            self.record_focus(FocusTarget::ServerFolder, &field);
            if field.changed() {
                self.server_notice.clear();
            }
            #[cfg(windows)]
            {
                let pick = theme::button(ui, &self.art, "Browse", size, true, theme::ButtonSkin::Standard);
                self.record_focus(FocusTarget::BrowseServer, &pick);
                if pick.clicked() {
                    match browse() {
                        Ok(Some(path)) => {
                            self.server_input = path;
                            self.server_notice.clear();
                        }
                        Ok(None) => {}
                        Err(e) => self.server_notice = e,
                    }
                }
            }
            let apply = theme::button(ui, &self.art, "Apply", size, ready && !self.server_input.trim().is_empty(), theme::ButtonSkin::Standard);
            self.record_focus(FocusTarget::ApplyServer, &apply);
            if apply.clicked() {
                self.begin_server_change();
            }
        });
    }

    pub(super) fn server_folder_hint(&self, ui: &mut egui::Ui) {
        if !self.server_notice.is_empty() {
            ui.small(&self.server_notice);
        } else if !self.idle_for_launcher_update() || self.update_installing() {
            ui.small("Close the game and wait for updates to finish before applying.");
        } else {
            ui.small("Choose server or its parent. Apply copies saves and keeps the original.");
        }
    }

    pub(super) fn changing_server(&mut self, ctx: &egui::Context) -> bool {
        let Some(job) = &self.server_change else { return false };
        let result = match job.try_recv() {
            Err(mpsc::TryRecvError::Empty) => {
                if ctx.input(|i| i.viewport().close_requested()) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                }
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.centered_and_justified(|ui| ui.heading("Copying and checking your server and saves…"));
                });
                ctx.request_repaint_after(Duration::from_millis(100));
                return true;
            }
            Err(mpsc::TryRecvError::Disconnected) => Err("Copy interrupted. Previous folder kept.".to_owned()),
            Ok(result) => result,
        };
        self.server_change = None;
        let switched = result.and_then(|root| {
            let folder = root.join("server");
            let previous = self.server_override.take();
            self.server_override = (self.launcher_dir.as_ref() != Some(&root)).then_some(root);
            if let Err(e) = self.try_save_prefs() {
                self.server_override = previous;
                return Err(e);
            }
            self.server_input = folder.display().to_string();
            Ok(())
        });
        match switched {
            Ok(()) => {
                self.server_notice = "Server folder saved. Play and updates will use this location.".into();
                self.check_server_on_start();
            }
            Err(e) => self.server_notice = format!("Folder unchanged. {e}"),
        }
        false
    }
}
