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

    #[test]
    fn tentative_navigation_keeps_the_current_track() {
        let queue = Queue::new(vec!["1".into(), "2".into()]);
        let mut candidate = queue.clone();

        assert!(candidate.has_next_track());
        assert_eq!(candidate.next_track().unwrap(), "2");
        assert!(!candidate.has_next_track());
        assert!(candidate.has_previous_track());
        assert_eq!(queue.current_track().unwrap(), "1");
    }
}
