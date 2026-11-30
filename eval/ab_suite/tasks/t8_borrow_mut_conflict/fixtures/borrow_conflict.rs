pub struct Job {
    pub tag: String,
    pub payload: String,
}

pub fn promote(jobs: &mut Vec<Job>, tag: &str) -> usize {
    let tail = jobs.as_slice();
    if let Some(index) = tail.iter().position(|job| job.tag == tag) {
        jobs.rotate_left(index);
    }
    tail.iter().filter(|job| job.tag == tag).count()
}
