#[cfg(test)]
mod queue_tests {

    use std::path::PathBuf;

    use player_core::Queue;

    #[test]
    fn empty_queue() {
        let mut queue = Queue::new(vec![]);

        queue.next();
        queue.previous();
        queue.current();
    }

    #[test]
    fn next_on_last_element_in_queue() {
        let paths: Vec<PathBuf> = vec!["1".into(), "2".into(), "3".into()];

        let mut queue = Queue::new(paths);

        queue.next();
        queue.next();
        queue.next();
        queue.next();
        queue.next();

        assert_eq!(queue.next(), None);
        assert_eq!(queue.current().unwrap(), "3")
    }

    #[test]
    fn back_on_first_element_in_queue() {
        let paths: Vec<PathBuf> = vec!["1".into(), "2".into(), "3".into()];

        let mut queue = Queue::new(paths);

        queue.previous();
        queue.previous();
        queue.previous();
        queue.previous();
        queue.previous();

        assert_eq!(queue.previous(), None);
        assert_eq!(queue.current().unwrap(), "1")
    }
}
