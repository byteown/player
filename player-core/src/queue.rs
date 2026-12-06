use std::path::{Path, PathBuf};

pub struct Queue {
    path_list: Vec<PathBuf>,
    current_index: usize,
}
impl Queue {
    pub fn new(path_list: Vec<PathBuf>) -> Queue {
        Queue {
            path_list,
            current_index: 0,
        }
    }
    pub fn current(&self) -> Option<&Path> {
        if self.path_list.is_empty() {
            return None;
        }

        Some(self.path_list[self.current_index].as_path())
    }
    pub fn next(&mut self) -> Option<&Path> {
        if self.path_list.is_empty() {
            return None;
        }

        if self.current_index >= self.path_list.len() - 1 {
            return None;
        }

        self.current_index += 1;

        self.current()
    }
    pub fn previous(&mut self) -> Option<&Path> {
        if self.current_index == 0 {
            return None;
        }

        self.current_index -= 1;

        self.current()
    }
}
