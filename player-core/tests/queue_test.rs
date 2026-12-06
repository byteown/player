#[cfg(test)]
mod queue_tests {

    use std::path::PathBuf;

    use player_core::Queue;

    #[test]
    fn empty_queue() {
        let mut queue = Queue::new(vec![]);

        assert_eq!(queue.next_track(), None);
        assert_eq!(queue.previous_track(), None);
        assert_eq!(queue.current_track(), None);
    }

    #[test]
    fn next_on_last_element_in_queue() {
        let paths: Vec<PathBuf> = vec!["1".into(), "2".into(), "3".into()];

        let mut queue = Queue::new(paths);

        queue.next_track();
        queue.next_track();
        queue.next_track();
        queue.next_track();
        queue.next_track();

        assert_eq!(queue.next_track(), None);
        assert_eq!(queue.current_track().unwrap(), "3")
    }

    #[test]
    fn back_on_first_element_in_queue() {
        let paths: Vec<PathBuf> = vec!["1".into(), "2".into(), "3".into()];

        let mut queue = Queue::new(paths);

        queue.previous_track();
        queue.previous_track();
        queue.previous_track();
        queue.previous_track();
        queue.previous_track();

        assert_eq!(queue.previous_track(), None);
        assert_eq!(queue.current_track().unwrap(), "1")
    }
}
