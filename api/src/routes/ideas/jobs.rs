//! What people in the game ask players for. The language model says it in somebody's voice, but
//! left to think of the job as well it asks for riddles, or for its own example every time.

use rand::seq::IndexedRandom;

use super::Quality::{self, *};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Job {
    /// What would do, as it would be put to a small child.
    pub hint: &'static str,
    pub quality: Quality,
}

const fn job(hint: &'static str, quality: Quality) -> Job {
    Job { hint, quality }
}

pub const JOBS: [Job; 60] = [
    job("something that gives off light in the dark", Glows),
    job("something bright to hang over a door", Glows),
    job("something to read by at night", Glows),
    job("something that glows, to keep by the bed", Glows),
    job("something that can fly over a hill", Flies),
    job("something with wings", Flies),
    job("something that can deliver a letter by air", Flies),
    job("something that floats on a pond", Swims),
    job("something to cross a river in", Swims),
    job("something that lives in the water", Swims),
    job("something tall enough to see from a long way off", Tall),
    job("something taller than a house", Tall),
    job("something to climb up for the view", Tall),
    job("something tiny enough to keep in a pocket", Tiny),
    job("something small enough to live in a teacup", Tiny),
    job("something to ride into town on", Rideable),
    job("something to ride that is not a horse", Rideable),
    job("something with wheels to get about on", Rideable),
    job("something that goes off with a bang", Explodes),
    job("something to knock down an old shed", Explodes),
    job("something very heavy to hold a door shut", Heavy),
    job("something too heavy for anybody to steal", Heavy),
    job("something fast enough to win a race", Fast),
    job("something that can outrun a dog", Fast),
    job("something that frightens birds away", Dangerous),
    job("something to guard a gate", Dangerous),
    job("something to frighten visitors", Dangerous),
    job("something to fight a monster with", Dangerous),
    job("something with a lot of teeth", Dangerous),
    job("something to keep the rain off", None),
    job("something comfortable to sit on", None),
    job("something soft to sleep on", None),
    job("something that makes a lot of noise", None),
    job("something to wake somebody up", None),
    job("something to carry shopping home", None),
    job("something to dig a hole with", None),
    job("something to keep warm by", None),
    job("something to wear to a party", None),
    job("something to wear on a cold head", None),
    job("something to eat that is not soup", None),
    job("something for a birthday present", None),
    job("something to cook dinner on", None),
    job("something to cut long grass", None),
    job("something to catch a fish with", None),
    job("something to catch a mouse with", None),
    job("something to play music on", None),
    job("something to dance with", None),
    job("something to hide inside", None),
    job("something to keep biscuits in", None),
    job("something to tell the time by", None),
    job("something to clean a very dirty floor", None),
    job("something to put out a fire", None),
    job("something to cheer up somebody sad", None),
    job("something to keep somebody company", None),
    job("something pretty to put in a garden", None),
    job("something to play with outside", None),
    job("something to live in", None),
    job("something to reach a high shelf", None),
    job("something to stand on a cake", None),
    job("something to win a prize at a village fair", None),
];

/// Any of them, though not one that was asked for lately if there is another.
pub fn any(not_like: &[String]) -> Job {
    let is_fresh = |job: &&Job| {
        !not_like
            .iter()
            .any(|old| old.to_lowercase().contains(job.hint))
    };
    let fresh: Vec<&Job> = JOBS.iter().filter(is_fresh).collect();
    let mut rng = rand::rng();
    let job = fresh.choose(&mut rng).copied();
    *job.or_else(|| JOBS.choose(&mut rng)).unwrap_or(&JOBS[0])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn every_job_is_one_thing_put_plainly_and_only_once() {
        let hints: HashSet<&str> = JOBS.iter().map(|job| job.hint).collect();
        assert_eq!(hints.len(), JOBS.len());
        for hint in hints {
            assert!(hint.starts_with("something "), "{hint}");
            assert!(hint.split(' ').count() <= 10, "{hint}");
        }
    }

    #[test]
    fn what_was_asked_for_lately_is_left_alone() {
        let old: Vec<String> = JOBS[1..]
            .iter()
            .map(|job| format!("I need {}. My aunt is here.", job.hint))
            .collect();
        assert!((0..50).all(|_| any(&old) == JOBS[0]));
        let all: Vec<String> = JOBS.iter().map(|job| job.hint.to_owned()).collect();
        any(&all);
    }
}
