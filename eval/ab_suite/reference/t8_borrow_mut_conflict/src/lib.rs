#[derive(Debug, PartialEq, Eq)]
pub struct Job {
    pub tag: String,
    pub payload: String,
}

pub fn promote(jobs: &mut [Job], tag: &str) -> usize {
    let mut front = 0;
    for index in 0..jobs.len() {
        let matches = jobs.get(index).is_some_and(|job| job.tag == tag);
        if matches {
            if let Some(span) = jobs.get_mut(front..=index) {
                span.rotate_right(1);
            }
            front += 1;
        }
    }
    front
}
