use t8_borrow_mut_conflict::{promote, Job};

fn jobs(tags: &[&str]) -> Vec<Job> {
    tags.iter()
        .enumerate()
        .map(|(index, tag)| Job {
            tag: (*tag).into(),
            payload: index.to_string(),
        })
        .collect()
}

#[test]
fn interleaving_preserves_groups_and_owned_buffers() {
    let mut jobs = jobs(&["a", "B", "b", "a", "b", "b", "a"]);
    let original: Vec<_> = jobs
        .iter()
        .map(|job| (job.tag.as_ptr(), job.payload.as_ptr()))
        .collect();
    assert_eq!(promote(&mut jobs, "b"), 3);
    let indices = [2, 4, 5, 0, 1, 3, 6];
    for (job, index) in jobs.iter().zip(indices) {
        assert_eq!(job.payload, index.to_string());
        assert_eq!((job.tag.as_ptr(), job.payload.as_ptr()), original[index]);
    }
}

#[test]
fn empty_repeat_and_all_matching() {
    assert_eq!(promote(&mut [], "a"), 0);
    let mut jobs = jobs(&["a", "a"]);
    assert_eq!(promote(&mut jobs, "a"), 2);
    assert_eq!(promote(&mut jobs, "b"), 0);
    assert_eq!(jobs[0].payload, "0");
    assert_eq!(jobs[1].payload, "1");
}
