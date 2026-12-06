#[cfg(test)]
mod queue_tests {

    use std::path::PathBuf;

    use player_core::Queue;

    #[test]
    fn empty_queue() {
        let queue = Queue::new(vec![]);

        assert!(queue.is_ok())
    }

    #[test]
    fn next_on_last_element_in_queue() {
        let paths: Vec<PathBuf> = vec!["1".into(), "2".into(), "3".into()];

        let mut queue = Queue::new(paths).unwrap();

        queue.next();
        queue.next();
        queue.next();
        queue.next();
        queue.next();

        assert_eq!(queue.current(), "3")
    }

    #[test]
    fn back_on_first_element_in_queue() {
        let paths: Vec<PathBuf> = vec!["1".into(), "2".into(), "3".into()];

        let mut queue = Queue::new(paths).unwrap();

        queue.previous();
        queue.previous();
        queue.previous();
        queue.previous();
        queue.previous();

        assert_eq!(queue.current(), "1")
    }
}
