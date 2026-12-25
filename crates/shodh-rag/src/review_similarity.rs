//! When two titles say the same task: the daily review's duplicates check. The titles are
//! read by the installed multilingual-e5 as queries, its form for comparing like with
//! like, and compared by cosine.

/// Similarity from which two titles are the same task, checked on labelled pairs
/// (`the_duplicate_cutoff_separates_duplicate_titles_with_e5`).
pub const DUPLICATE_SIMILARITY: f32 = 0.90;

/// The cosine of two vectors; 0 when one is all zeros or their lengths differ.
pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() {
        return 0.0;
    }
    let (mut dot, mut aa, mut bb) = (0.0f32, 0.0f32, 0.0f32);
    for (x, y) in a.iter().zip(b) {
        dot += x * y;
        aa += x * x;
        bb += y * y;
    }
    let norms = (aa * bb).sqrt();
    if norms > 0.0 {
        dot / norms
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(serde::Deserialize)]
    struct Pair {
        a: String,
        b: String,
        duplicate: bool,
    }

    fn pairs() -> Vec<Pair> {
        serde_json::from_str(include_str!(
            "review_similarity/fixtures/duplicate_titles.json"
        ))
        .unwrap()
    }

    #[test]
    fn cosine_compares_directions() {
        assert!((cosine(&[1.0, 2.0], &[2.0, 4.0]) - 1.0).abs() < 1e-6);
        assert!(cosine(&[1.0, 0.0], &[0.0, 3.0]).abs() < 1e-6);
        assert_eq!(cosine(&[0.0, 0.0], &[1.0, 1.0]), 0.0);
        assert_eq!(cosine(&[1.0], &[1.0, 1.0]), 0.0);
    }

    #[test]
    fn the_labelled_titles_are_thirty_duplicates_and_thirty_near_misses() {
        let pairs = pairs();
        assert_eq!(pairs.iter().filter(|p| p.duplicate).count(), 30);
        assert_eq!(pairs.iter().filter(|p| !p.duplicate).count(), 30);
        assert!(pairs.iter().all(|p| p.a != p.b));
    }

    /// Every labelled duplicate reaches the shipped cutoff and no near miss does. When it
    /// fails, the printed scores are what to decide on: neither the cutoff nor the pairs
    /// are changed to make it pass.
    #[test]
    #[cfg_attr(
        not(shodh_test_models),
        ignore = "requires SHODH_TEST_MODELS containing multilingual-e5-base/"
    )]
    fn the_duplicate_cutoff_separates_duplicate_titles_with_e5() {
        use crate::embeddings::e5::{
            int8_exact, E5Config, E5Embeddings, E5Mode, E5Variant, VariantRule,
        };
        let root = std::env::var_os("SHODH_TEST_MODELS")
            .expect("SHODH_TEST_MODELS must point at the models directory to run this test");
        let config = E5Config::auto_detect(std::path::Path::new(&root))
            .expect("multilingual-e5-base under SHODH_TEST_MODELS")
            .with_compute(crate::compute::provider::ComputePreference::Cpu);
        let pairs = pairs();
        let mut wrong: Vec<String> = Vec::new();
        for variant in E5Variant::ALL {
            let config = config.clone().with_rule(VariantRule::Index(variant));
            assert!(
                config.can_load(),
                "{} is not installed",
                variant.file_name()
            );
            // int8 counts only where Shodh builds int8 indexes; elsewhere it is printed.
            let checked = variant == E5Variant::Fp16 || int8_exact();
            let e5 = E5Embeddings::new(config).expect("load E5");
            let vector = |title: &str| {
                e5.embed_with_mode(&title.trim().to_lowercase(), E5Mode::Query)
                    .expect("embed")
            };
            let mut scores: Vec<(f32, &Pair)> = pairs
                .iter()
                .map(|p| (cosine(&vector(&p.a), &vector(&p.b)), p))
                .collect();
            scores.sort_by(|x, y| y.0.total_cmp(&x.0));
            for (score, p) in &scores {
                let right = (*score >= DUPLICATE_SIMILARITY) == p.duplicate;
                let line = format!(
                    "{} {score:.4} {:9} {:5} {} | {}",
                    variant.label(),
                    if p.duplicate {
                        "duplicate"
                    } else {
                        "near miss"
                    },
                    if right { "right" } else { "WRONG" },
                    p.a,
                    p.b
                );
                eprintln!("{line}");
                if checked && !right {
                    wrong.push(line);
                }
            }
        }
        assert!(
            wrong.is_empty(),
            "{} pairs are on the wrong side of {DUPLICATE_SIMILARITY}:\n{}",
            wrong.len(),
            wrong.join("\n")
        );
    }
}
