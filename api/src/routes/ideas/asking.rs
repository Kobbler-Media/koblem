//! What sets somebody off asking for something. The language model makes the trouble up, but asked
//! the same question every time it gives the same few answers, so each time it is pointed at
//! another subject and shown other examples.

use rand::seq::IndexedRandom;

const SHOWN: usize = 3;

const SUBJECTS: [&str; 36] = [
    "a wedding",
    "a funeral",
    "a rival",
    "a bet",
    "a visitor who will not leave",
    "somebody who is late",
    "a pet",
    "a farm animal",
    "wild birds",
    "the pond",
    "the weather",
    "a neighbour",
    "a relative",
    "an old friend",
    "a party",
    "a secret",
    "something stolen",
    "a long journey",
    "the night",
    "a noise",
    "a job they have just started",
    "a competition",
    "a performance",
    "a garden",
    "a very dull evening",
    "a ghost",
    "a letter",
    "food",
    "somebody they want to impress",
    "a promise they made",
    "a school",
    "the church",
    "somebody who is sad",
    "a big hole",
    "getting out of something",
    "a birthday",
];

pub struct Example {
    trouble: &'static str,
    job: &'static str,
    request: &'static str,
}

const fn example(trouble: &'static str, job: &'static str, request: &'static str) -> Example {
    Example {
        trouble,
        job,
        request,
    }
}

const EXAMPLES: [Example; 12] = [
    example(
        "the crows have started bringing chairs",
        "something that frightens crows",
        "I need something to frighten the crows. They have started bringing chairs.",
    ),
    example(
        "a sister has moved upstairs out of spite",
        "something that can carry a piano",
        "Could you make something that can carry a piano? My sister has moved upstairs out of spite.",
    ),
    example(
        "the village clock only says nearly",
        "something that tells people it is lunchtime",
        "The village clock just says nearly. We need something to tell everybody it is lunchtime.",
    ),
    example(
        "a cow keeps winning at cards",
        "something to distract a cow",
        "I need something to distract a cow. She is up eleven pounds.",
    ),
    example(
        "there are two funerals at once",
        "something that could pass for me from behind",
        "Make me something that could pass for me from behind. I have two funerals at three.",
    ),
    example(
        "the bus stopped coming in March",
        "something to get to town on",
        "The bus stopped coming in March. I need something to get to town on.",
    ),
    example(
        "the pond has gone quiet",
        "something to liven up a pond",
        "Our pond has gone very quiet. Could you make something to liven it up?",
    ),
    example(
        "a neighbour grew his hedge on purpose",
        "something to see over a hedge from",
        "He has let his hedge grow on purpose. I need something to see over it from.",
    ),
    example(
        "the wrong letter has been posted",
        "something that can catch a postman",
        "I have posted the wrong letter. I need something that can catch a postman.",
    ),
    example(
        "nobody claps at choir practice",
        "something that claps",
        "Could you make something that claps? Choir practice has been very hard on us.",
    ),
    example(
        "somebody else is bringing a horse",
        "something grander than a horse",
        "I need something grander than a horse. My cousin is bringing hers to the christening.",
    ),
    example(
        "the wedding cake has nobody on top",
        "something to stand on a wedding cake",
        "I need something to stand on top of a wedding cake. The couple would rather not.",
    ),
];

#[derive(Debug, Clone, Copy)]
pub struct Spark {
    pub subject: &'static str,
    examples: [usize; SHOWN],
}

impl Spark {
    pub fn any() -> Self {
        let mut rng = rand::rng();
        let shown = rand::seq::index::sample(&mut rng, EXAMPLES.len(), SHOWN);
        Self {
            subject: SUBJECTS.choose(&mut rng).copied().unwrap_or(SUBJECTS[0]),
            examples: std::array::from_fn(|nth| shown.index(nth)),
        }
    }

    pub fn examples(&self) -> String {
        let shown = self.examples.iter().map(|nth| {
            let Example {
                trouble,
                job,
                request,
            } = &EXAMPLES[*nth];
            format!("trouble: {trouble}; job: {job}; request: {request}")
        });
        shown.collect::<Vec<_>>().join("\n")
    }
}

/// Whether it is only one of ours again.
pub fn is_ours(job: &str) -> bool {
    let plain = |words: &str| words.trim_end_matches('.').to_lowercase();
    EXAMPLES.iter().any(|ours| plain(ours.job) == plain(job))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn it_is_set_off_by_something_else_each_time() {
        let sparks: Vec<Spark> = (0..200).map(|_| Spark::any()).collect();
        let subjects: HashSet<&str> = sparks.iter().map(|it| it.subject).collect();
        assert!(subjects.len() > 20);
        for spark in sparks {
            let shown: HashSet<usize> = spark.examples.into_iter().collect();
            assert_eq!(shown.len(), SHOWN);
            assert_eq!(spark.examples().lines().count(), SHOWN);
        }
    }

    #[test]
    fn the_examples_keep_to_what_they_are_examples_of() {
        for Example {
            trouble,
            job,
            request,
        } in &EXAMPLES
        {
            assert!(trouble.split(' ').count() <= 10, "{trouble}");
            assert!(
                job.starts_with("something ") && job.split(' ').count() <= 9,
                "{job}"
            );
            assert!(request.split(' ').count() <= 18, "{request}");
        }
        assert!(is_ours("Something that claps.") && !is_ours("something that sings"));
    }
}
