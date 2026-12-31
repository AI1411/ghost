use super::*;
use crate::domain::DirectoryUsage;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Breakdown {
    pub(crate) dirs: Arc<[DirectoryUsage]>,
    pub(crate) cursor: usize,
    index: usize,
    parents: Vec<(usize, usize)>,
}

impl RenderSnapshot {
    pub(crate) fn detail_breakdown(&self) -> Option<Breakdown> {
        let state = &self.interaction;
        let key = state.detail_key.as_ref()?;
        if state.tab != AppTab::Storage || state.storage_view == StorageView::Changes {
            return None;
        }
        let row = self
            .artifacts
            .iter()
            .find(|row| artifact_key(&row.artifact.path) == *key)?;
        let dirs = row.artifact.directories.clone();
        (!dirs.is_empty()).then(|| Breakdown {
            dirs,
            cursor: 0,
            index: 0,
            parents: Vec::new(),
        })
    }
}

impl Breakdown {
    pub(crate) fn current(&self) -> &DirectoryUsage {
        &self.dirs[self.index]
    }

    pub(crate) fn path(&self) -> PathBuf {
        self.parents
            .iter()
            .map(|(i, _)| &self.dirs[*i].name)
            .chain([&self.current().name])
            .collect()
    }

    pub(crate) fn capacity(height: usize) -> usize {
        height.saturating_sub(7).max(1)
    }
}

impl AppController {
    pub(super) fn handle_breakdown(&mut self, input: AppInput, height: usize) -> Vec<AppAction> {
        let tree = self.interaction.breakdown.as_mut().unwrap();
        let page = Breakdown::capacity(height);
        let last = tree.current().children.len().saturating_sub(1);
        match input {
            AppInput::Enter | AppInput::MoveRight => {
                if let Some(&child) = tree.current().children.get(tree.cursor) {
                    tree.parents.push((tree.index, tree.cursor));
                    tree.index = child;
                    tree.cursor = 0;
                }
            }
            AppInput::Escape | AppInput::MoveLeft => {
                if let Some((index, cursor)) = tree.parents.pop() {
                    tree.index = index;
                    tree.cursor = cursor;
                } else {
                    self.interaction.breakdown = None;
                }
            }
            AppInput::MoveDown => tree.cursor = (tree.cursor + 1).min(last),
            AppInput::MoveUp => tree.cursor = tree.cursor.saturating_sub(1),
            AppInput::PageDown => tree.cursor = (tree.cursor + page).min(last),
            AppInput::PageUp => tree.cursor = tree.cursor.saturating_sub(page),
            AppInput::Home => tree.cursor = 0,
            AppInput::End => tree.cursor = last,
            AppInput::Resize => {}
            _ => return Vec::new(),
        }
        vec![AppAction::Render(Box::new(self.snapshot()))]
    }
}
