use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone)]
pub struct Queue {
    path_list: Arc<[PathBuf]>,
    current_index: usize,
}
impl Queue {
    pub fn new(path_list: Vec<PathBuf>) -> Queue {
        Queue {
            path_list: path_list.into(),
            current_index: 0,
        }
    }
    pub fn current_track(&self) -> Option<&Path> {
        self.path_list.get(self.current_index).map(PathBuf::as_path)
    }
    pub fn has_next_track(&self) -> bool {
        self.current_index + 1 < self.path_list.len()
    }
    pub fn has_previous_track(&self) -> bool {
        self.current_index > 0
    }
    pub fn next_track(&mut self) -> Option<&Path> {
        if !self.has_next_track() {
            return None;
        }

        self.current_index += 1;

        self.current_track()
    }
    pub fn previous_track(&mut self) -> Option<&Path> {
        if !self.has_previous_track() {
            return None;
        }

        self.current_index -= 1;

        self.current_track()
    }
}
