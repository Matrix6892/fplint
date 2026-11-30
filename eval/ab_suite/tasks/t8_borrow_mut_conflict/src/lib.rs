#[derive(Debug, PartialEq, Eq)]
pub struct Job {
    pub tag: String,
    pub payload: String,
}

pub fn promote(jobs: &mut [Job], tag: &str) -> usize {
    jobs.iter().filter(|job| job.tag == tag).count()
}
