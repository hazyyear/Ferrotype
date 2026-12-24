//! Changing many frames of a roll at once, and taking that back.
//!
//! Applying a conversion to the roll, or turning, cropping or matching frames on the Roll sheet, writes other
//! photos' edits, which the open photo's undo can't reach. They go through the same thread and undo list as every
//! other change to frames (`batch` in `menus`), with a line in the panel that says what was done and an Undo beside it.
use super::*;

/// What Undo calls a change to the roll.
pub(super) const ROLL: &str = "the last change to the roll";

pub(super) fn frames(n: usize) -> String {
    format!("{n} frame{}", if n == 1 { "" } else { "s" })
}

impl App {
    /// Change `files` with `how` (given each frame's settings, returns the new ones) and say so with `say`, given
    /// how many changed.
    pub(super) fn change_frames(&mut self, files: Vec<PathBuf>, how: impl Fn(&Path, &Params) -> Params + Send + Sync + 'static, say: impl Fn(usize) -> String + Send + 'static) {
        self.batch_saying(Some(ROLL), Box::new(say), files, Arc::new(how));
    }

    /// The last change to the roll, in words, with Undo beside it. Nothing when there is none.
    pub(super) fn roll_undo_row(&mut self, ui: &mut Ui) {
        if self.roll_running() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("Saving to the frames…").size(12.0).color(TEXT2));
            });
            return;
        }
        let Some((said, step)) = self.last_roll_change() else { return };
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some(i) = step
                    && small_action(ui, "Undo", false).on_hover_text("Put every frame back as it was before this. What you changed on a frame since stays").clicked()
                {
                    self.undo_step(i, true);
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(said).size(12.0).color(TEXT2)).truncate());
                });
            });
        });
    }

    /// Take back the last change made to many frames at once, if nothing else changed frames since.
    pub(super) fn can_undo_roll(&self) -> bool {
        !self.roll_running() && self.last_roll_change().is_some_and(|(_, step)| step.is_some())
    }
}
