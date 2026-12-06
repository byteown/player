use std::path::{Path, PathBuf};

use crate::LibError;

pub struct Queue {
    path_list: Vec<PathBuf>,
    current_index: usize,
}
impl Queue {
    pub fn new(path_list: Vec<PathBuf>) -> Result<Queue, LibError> {
        Ok(Queue {
            path_list,
            current_index: 0,
        })
    }

    pub fn current(&self) -> &Path {
        self.path_list[self.current_index].as_path()
    }
    pub fn next(&mut self) {
        if self.current_index + 1 > self.path_list.len() - 1 {
            return;
        }

        self.current_index += 1
    }
    pub fn previous(&mut self) {
        if self.current_index == 0 {
            return;
        }

        self.current_index -= 1
    }
}
