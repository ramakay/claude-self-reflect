//! Deterministic linear residual re-ranker.

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::storage::trained_rerank::ModelAttempt;
use crate::storage::Storage;

use super::rerank::RankCandidate;

pub const FEATURE_SCHEMA: i64 = 2;
pub const FEATURE_COUNT: usize = 30;
pub const RESIDUAL_CAP: f64 = 0.25;
pub const MIN_TRAIN_IMPRESSIONS: usize = 200;
pub const MIN_EVAL_IMPRESSIONS: usize = 50;
pub const MIN_EVAL_CLUSTERS: usize = 10;
pub const MIN_CLUSTER_CANDIDATES: usize = 5;
const EPOCHS: usize = 200;
const LEARNING_RATE: f64 = 0.05;
const L2: f64 = 0.001;
const NORMALIZED_FEATURES: [usize; 8] = [0, 1, 2, 3, 4, 27, 28, 29];
pub const NUISANCE_FEATURES: std::ops::Range<usize> = 27..30;

#[derive(Debug, Clone, PartialEq)]
pub struct TrainingSample {
    pub features: [f64; FEATURE_COUNT],
    pub available: [bool; FEATURE_COUNT],
    pub target: f64,
    pub weight: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Normalization {
    pub means: Vec<f64>,
    pub scales: Vec<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinearModel {
    pub weights: Vec<f64>,
    pub bias: f64,
    pub normalization: Normalization,
    pub seed: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedWeights {
    weights: Vec<f64>,
    bias: f64,
}

#[derive(Debug, Clone)]
pub struct FeatureInput<'a> {
    pub cosine: Option<f64>,
    pub decayed_score: Option<f64>,
    pub recency: Option<f64>,
    pub graph_proximity: Option<f64>,
    pub baseline_score: Option<f64>,
    pub source_type: &'a str,
    pub intent: &'a str,
    pub author: Option<&'a str>,
    pub is_scaffold: bool,
    pub is_mechanic: bool,
    pub supersedes: bool,
    pub shown_rank_percentile: Option<f64>,
    pub impression_size: Option<f64>,
    pub legacy: Option<bool>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FeatureRow {
    pub values: [f64; FEATURE_COUNT],
    pub available: [bool; FEATURE_COUNT],
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RuntimeFeatureContext {
    pub cosine: Option<f64>,
    pub decayed_score: Option<f64>,
    pub recency: Option<f64>,
    pub graph_proximity: Option<f64>,
    pub source_type: String,
}

impl Normalization {
    fn fit(samples: &[TrainingSample]) -> Self {
        let mut means = vec![0.0; FEATURE_COUNT];
        let mut scales = vec![1.0; FEATURE_COUNT];
        for index in NORMALIZED_FEATURES {
            let available_weight = samples
                .iter()
                .filter(|sample| sample.available[index])
                .map(|sample| sample.weight)
                .sum::<f64>();
            if available_weight <= f64::EPSILON {
                continue;
            }
            means[index] = samples
                .iter()
                .filter(|sample| sample.available[index])
                .map(|sample| sample.features[index] * sample.weight)
                .sum::<f64>()
                / available_weight;
            let variance = samples
                .iter()
                .filter(|sample| sample.available[index])
                .map(|sample| {
                    let centered = sample.features[index] - means[index];
                    centered * centered * sample.weight
                })
                .sum::<f64>()
                / available_weight;
            let scale = variance.sqrt();
            if scale.is_finite() && scale > f64::EPSILON {
                scales[index] = scale;
            }
        }
        Self { means, scales }
    }

    pub fn apply(
        &self,
        features: &[f64; FEATURE_COUNT],
        available: &[bool; FEATURE_COUNT],
    ) -> Option<[f64; FEATURE_COUNT]> {
        if self.means.len() != FEATURE_COUNT || self.scales.len() != FEATURE_COUNT {
            return None;
        }
        let mut normalized = *features;
        for index in NORMALIZED_FEATURES {
            let scale = self.scales[index];
            if !scale.is_finite() || scale <= 0.0 || !self.means[index].is_finite() {
                return None;
            }
            normalized[index] = if available[index] {
                (features[index] - self.means[index]) / scale
            } else {
                0.0
            };
        }
        normalized
            .iter()
            .all(|value| value.is_finite())
            .then_some(normalized)
    }
}

impl LinearModel {
    pub fn probability(&self, features: &FeatureRow) -> Option<f64> {
        if self.weights.len() != FEATURE_COUNT || !self.bias.is_finite() {
            return None;
        }
        let normalized = self
            .normalization
            .apply(&features.values, &features.available)?;
        let linear =
            self.weights
                .iter()
                .zip(normalized)
                .try_fold(self.bias, |sum, (weight, value)| {
                    (weight.is_finite() && value.is_finite()).then_some(sum + weight * value)
                })?;
        Some(sigmoid(linear))
    }

    pub fn persistence_json(&self) -> Result<(String, String)> {
        Ok((
            serde_json::to_string(&PersistedWeights {
                weights: self.weights.clone(),
                bias: self.bias,
            })?,
            serde_json::to_string(&self.normalization)?,
        ))
    }

    pub fn from_attempt(attempt: &ModelAttempt, classifier_hash: &str) -> Result<Self> {
        if attempt.gate_status != "passed" || attempt.feature_schema != FEATURE_SCHEMA {
            anyhow::bail!("model attempt is not passing or feature-compatible");
        }
        if attempt.classifier_hash != classifier_hash {
            anyhow::bail!("model attempt reaction classifier is stale");
        }
        let gate_is_valid = attempt
            .baseline_ndcg5
            .zip(attempt.trained_ndcg5)
            .is_some_and(|(baseline, trained)| {
                gate_passes(
                    baseline,
                    trained,
                    usize::try_from(attempt.cluster_wins).unwrap_or(0),
                    usize::try_from(attempt.cluster_losses).unwrap_or(usize::MAX),
                )
            })
            && attempt.train_impressions >= MIN_TRAIN_IMPRESSIONS as i64
            && attempt.eval_impressions >= MIN_EVAL_IMPRESSIONS as i64
            && attempt.eval_clusters >= MIN_EVAL_CLUSTERS as i64
            && attempt.curated_case_count
                >= crate::storage::trained_rerank::MIN_CURATED_CASES as i64
            && curated_receipt_passes(
                attempt.curated_baseline_score,
                attempt.curated_trained_score,
                crate::storage::trained_rerank::CURATED_VETO_EPSILON,
            );
        if !gate_is_valid {
            anyhow::bail!(
                "persisted passing gate does not satisfy current chronological and curated receipts"
            );
        }
        let persisted: PersistedWeights = serde_json::from_str(
            attempt
                .weights_json
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("missing weights"))?,
        )?;
        let normalization: Normalization = serde_json::from_str(
            attempt
                .normalization_json
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("missing normalization"))?,
        )?;
        let model = Self {
            weights: persisted.weights,
            bias: persisted.bias,
            normalization,
            seed: u64::try_from(attempt.seed).map_err(|_| anyhow::anyhow!("invalid seed"))?,
        };
        if model.weights.len() != FEATURE_COUNT
            || model.weights.iter().any(|value| !value.is_finite())
            || !model.bias.is_finite()
            || model.normalization.means.len() != FEATURE_COUNT
            || model.normalization.scales.len() != FEATURE_COUNT
            || model
                .normalization
                .means
                .iter()
                .any(|value| !value.is_finite())
            || model
                .normalization
                .scales
                .iter()
                .any(|value| !value.is_finite() || *value <= 0.0)
        {
            anyhow::bail!("model parameters are malformed or non-finite");
        }
        Ok(model)
    }
}

pub fn feature_vector(input: &FeatureInput<'_>) -> FeatureRow {
    fn set_feature(
        features: &mut [f64; FEATURE_COUNT],
        available: &mut [bool; FEATURE_COUNT],
        index: usize,
        value: Option<f64>,
    ) {
        if let Some(value) = value.filter(|value| value.is_finite()) {
            features[index] = value;
            available[index] = true;
        }
    }
    let mut features = [0.0; FEATURE_COUNT];
    let mut available = [false; FEATURE_COUNT];
    set_feature(
        &mut features,
        &mut available,
        0,
        input.cosine.map(|value| value.clamp(0.0, 1.0)),
    );
    set_feature(
        &mut features,
        &mut available,
        1,
        input.decayed_score.map(|value| value.clamp(0.0, 1.0)),
    );
    set_feature(
        &mut features,
        &mut available,
        2,
        input.recency.map(|value| value.clamp(0.0, 1.0)),
    );
    set_feature(
        &mut features,
        &mut available,
        3,
        input.graph_proximity.map(|value| value.clamp(0.0, 1.0)),
    );
    set_feature(
        &mut features,
        &mut available,
        4,
        input.baseline_score.map(|value| value.clamp(0.0, 1.0)),
    );
    let source_index = match input.source_type {
        "chunk" => 5,
        "reflection" => 6,
        "episode" => 7,
        "story" => 8,
        "briefing" => 9,
        "code_graph" | "code_evolution" => 10,
        "anti_pattern" => 11,
        "plan" => 12,
        "session" => 13,
        _ => 14,
    };
    features[source_index] = 1.0;
    available[source_index] = true;
    let intent_index = match input.intent {
        "continue" => 15,
        "state_recall" => 16,
        "explore" => 17,
        "session_start" => 18,
        _ => 19,
    };
    features[intent_index] = 1.0;
    available[intent_index] = true;
    let author_index = match input.author {
        Some("user") => 20,
        Some("assistant") => 21,
        Some("tool_result") => 22,
        _ => 23,
    };
    features[author_index] = 1.0;
    available[author_index] = true;
    features[24] = f64::from(input.is_scaffold);
    features[25] = f64::from(input.is_mechanic);
    features[26] = f64::from(input.supersedes);
    available[24..=26].fill(true);
    set_feature(
        &mut features,
        &mut available,
        27,
        input.shown_rank_percentile,
    );
    set_feature(&mut features, &mut available, 28, input.impression_size);
    set_feature(
        &mut features,
        &mut available,
        29,
        input.legacy.map(f64::from),
    );
    FeatureRow {
        values: features,
        available,
    }
}

#[derive(Clone, Copy)]
struct XorShift64(u64);

impl XorShift64 {
    fn next(&mut self) -> u64 {
        let mut value = self.0;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.0 = value;
        value
    }
}

fn sigmoid(value: f64) -> f64 {
    if value >= 0.0 {
        1.0 / (1.0 + (-value).exp())
    } else {
        let exp = value.exp();
        exp / (1.0 + exp)
    }
}

pub fn train(samples: &[TrainingSample], seed: u64) -> Result<LinearModel> {
    if samples.is_empty()
        || samples.iter().any(|sample| {
            !matches!(sample.target, 0.0 | 1.0)
                || !sample.weight.is_finite()
                || sample.weight <= 0.0
                || sample
                    .features
                    .iter()
                    .zip(sample.available)
                    .any(|(value, available)| available && !value.is_finite())
        })
    {
        anyhow::bail!("training samples are empty, non-finite, or invalid");
    }
    let positives = samples.iter().filter(|sample| sample.target == 1.0).count();
    let negatives = samples.len() - positives;
    if positives == 0 || negatives == 0 {
        anyhow::bail!("training requires both target classes");
    }
    let normalization = Normalization::fit(samples);
    let normalized = samples
        .iter()
        .map(|sample| {
            normalization
                .apply(&sample.features, &sample.available)
                .ok_or_else(|| anyhow::anyhow!("invalid normalization"))
        })
        .collect::<Result<Vec<_>>>()?;
    let positive_weight: f64 = samples
        .iter()
        .filter(|sample| sample.target == 1.0)
        .map(|sample| sample.weight)
        .sum();
    let negative_weight: f64 = samples
        .iter()
        .filter(|sample| sample.target == 0.0)
        .map(|sample| sample.weight)
        .sum();
    let total_weight = positive_weight + negative_weight;
    let positive_balance = total_weight / (2.0 * positive_weight);
    let negative_balance = total_weight / (2.0 * negative_weight);
    let mut weights = vec![0.0; FEATURE_COUNT];
    let mut bias = 0.0;
    let mut order: Vec<usize> = (0..samples.len()).collect();
    let mut rng = XorShift64(seed.max(1));
    for epoch in 0..EPOCHS {
        for index in (1..order.len()).rev() {
            let swap = (rng.next() as usize) % (index + 1);
            order.swap(index, swap);
        }
        let learning_rate = LEARNING_RATE / (1.0 + epoch as f64 * 0.01);
        for &sample_index in &order {
            let sample = &samples[sample_index];
            let features = &normalized[sample_index];
            let linear = weights
                .iter()
                .zip(features)
                .map(|(weight, value)| weight * value)
                .sum::<f64>()
                + bias;
            let class_weight = if sample.target == 1.0 {
                positive_balance
            } else {
                negative_balance
            };
            let error = (sigmoid(linear) - sample.target) * sample.weight * class_weight;
            for (weight, value) in weights.iter_mut().zip(features) {
                *weight -= learning_rate * (error * value + L2 * *weight);
            }
            bias -= learning_rate * error;
        }
    }
    if weights.iter().any(|weight| !weight.is_finite()) || !bias.is_finite() {
        anyhow::bail!("training produced non-finite parameters");
    }
    Ok(LinearModel {
        weights,
        bias,
        normalization,
        seed,
    })
}

pub fn bounded_residual(probability: f64) -> f64 {
    ((2.0 * probability - 1.0).clamp(-1.0, 1.0)) * RESIDUAL_CAP
}

pub fn gate_passes(
    baseline_ndcg5: f64,
    trained_ndcg5: f64,
    cluster_wins: usize,
    cluster_losses: usize,
) -> bool {
    baseline_ndcg5.is_finite()
        && trained_ndcg5.is_finite()
        && trained_ndcg5 > baseline_ndcg5 + f64::EPSILON
        && cluster_wins > cluster_losses
}

fn curated_receipt_passes(
    baseline_mrr: Option<f64>,
    trained_mrr: Option<f64>,
    epsilon: f64,
) -> bool {
    epsilon.is_finite()
        && epsilon >= 0.0
        && baseline_mrr
            .zip(trained_mrr)
            .is_some_and(|(baseline, trained)| {
                baseline.is_finite() && trained.is_finite() && trained + epsilon >= baseline
            })
}

pub fn trained_rerank_requested() -> bool {
    std::env::var("CSR_TRAINED_RERANK").as_deref() == Ok("1")
}

pub fn latest_compatible_model(storage: &Storage) -> Result<Option<(ModelAttempt, LinearModel)>> {
    let Some(attempt) = storage.latest_passing_rerank_model_attempt(FEATURE_SCHEMA)? else {
        return Ok(None);
    };
    let classifier_hash = crate::hooks::reaction::classifier_hash();
    let model = LinearModel::from_attempt(&attempt, &classifier_hash)?;
    Ok(Some((attempt, model)))
}

fn candidate_recency(timestamp: Option<&str>) -> Option<f64> {
    let timestamp = timestamp.and_then(crate::temporal::parse_timestamp)?;
    let age_seconds = (chrono::Utc::now() - timestamp).num_seconds().max(0) as f64;
    if !age_seconds.is_finite() {
        return None;
    };
    let age_days = age_seconds / 86_400.0;
    Some(0.5_f64.powf(age_days / 14.0))
}

fn score_runtime_candidates(
    model: &LinearModel,
    candidates: &[RankCandidate],
    intent: &str,
    contexts: &std::collections::HashMap<String, RuntimeFeatureContext>,
) -> Option<Vec<(usize, f64)>> {
    let baselines = super::rerank::recall_scores(candidates);
    let mut scored = Vec::with_capacity(candidates.len());
    for (index, (candidate, baseline)) in candidates.iter().zip(baselines).enumerate() {
        let provenance = candidate.provenance.as_ref();
        let context = contexts.get(&candidate.id);
        let features = feature_vector(&FeatureInput {
            cosine: context.and_then(|value| value.cosine),
            decayed_score: context
                .and_then(|value| value.decayed_score)
                .or(Some(f64::from(candidate.cosine))),
            recency: context
                .and_then(|value| value.recency)
                .or_else(|| candidate_recency(candidate.timestamp.as_deref())),
            graph_proximity: context.and_then(|value| value.graph_proximity),
            baseline_score: Some(f64::from(baseline)),
            source_type: context
                .map(|value| value.source_type.as_str())
                .filter(|value| !value.is_empty())
                .unwrap_or("chunk"),
            intent,
            author: (candidate.min_trust >= crate::provenance::TrustTier::UserHistory)
                .then_some("user"),
            is_scaffold: super::rerank::is_scaffold_text(&candidate.content),
            is_mechanic: super::rerank::is_mechanic_text(&candidate.content),
            supersedes: provenance.is_some_and(|value| value.supersedes.is_some()),
            shown_rank_percentile: None,
            impression_size: None,
            legacy: None,
        });
        let probability = model.probability(&features)?;
        let mut residual = bounded_residual(probability);
        if super::rerank::is_scaffold_text(&candidate.content)
            || super::rerank::is_mechanic_text(&candidate.content)
            || super::rerank::is_poison_candidate(candidate)
        {
            residual = residual.min(0.0);
        }
        scored.push((index, f64::from(baseline) + residual));
    }
    scored.sort_by(|left, right| {
        right
            .1
            .partial_cmp(&left.1)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    Some(scored)
}

/// Return a trained ordering only when the explicit flag and latest-gate
/// contract both pass. `None` means the caller must use deterministic rerank.
pub fn rerank_with_latest(
    storage: &Storage,
    candidates: &[RankCandidate],
    intent: &str,
) -> Option<Vec<RankCandidate>> {
    rerank_with_latest_scored(
        storage,
        candidates,
        intent,
        &std::collections::HashMap::new(),
    )
    .map(|rows| rows.into_iter().map(|(candidate, _)| candidate).collect())
}

/// Same guarded runtime path as [`rerank_with_latest`], retaining the exact
/// final score for response surfaces that expose ranking scores.
pub fn rerank_with_latest_scored(
    storage: &Storage,
    candidates: &[RankCandidate],
    intent: &str,
    contexts: &std::collections::HashMap<String, RuntimeFeatureContext>,
) -> Option<Vec<(RankCandidate, f64)>> {
    if !trained_rerank_requested() || candidates.is_empty() {
        return None;
    }
    let (_, model) = latest_compatible_model(storage).ok().flatten()?;
    rerank_with_model_scored(candidates, intent, contexts, &model).ok()
}

/// Apply an already-validated candidate model through the production recall
/// adapter. The nightly curated veto uses this explicit path so it neither
/// mutates process environment nor substitutes a second scoring implementation.
pub fn rerank_with_model_scored(
    candidates: &[RankCandidate],
    intent: &str,
    contexts: &std::collections::HashMap<String, RuntimeFeatureContext>,
    model: &LinearModel,
) -> Result<Vec<(RankCandidate, f64)>> {
    let order = score_runtime_candidates(model, candidates, intent, contexts)
        .ok_or_else(|| anyhow::anyhow!("candidate model could not score runtime features"))?;
    Ok(order
        .into_iter()
        .map(|(index, score)| (candidates[index].clone(), score))
        .collect())
}

/// Prompt-submit adapter over the predictor's existing candidates. It shares
/// the schema-v2 feature builder and poison clamp with recall; provenance-only
/// retrieval never calls this path.
pub fn rerank_prompt_with_latest(
    storage: &Storage,
    candidates: &[crate::injection::predictor::ScoredResult],
    intent: &str,
) -> Option<Vec<crate::injection::predictor::ScoredResult>> {
    if !trained_rerank_requested() || candidates.is_empty() {
        return None;
    }
    let (_, model) = latest_compatible_model(storage).ok().flatten()?;
    rerank_prompt_with_model(candidates, intent, &model)
}

pub fn rerank_prompt_with_model(
    candidates: &[crate::injection::predictor::ScoredResult],
    intent: &str,
    model: &LinearModel,
) -> Option<Vec<crate::injection::predictor::ScoredResult>> {
    let mut scored = Vec::with_capacity(candidates.len());
    for (index, candidate) in candidates.iter().enumerate() {
        let recency = candidate.signals.iter().find_map(|signal| match signal {
            crate::injection::predictor::Signal::RecencyBoost(value) => Some(f64::from(*value)),
            _ => None,
        });
        let scaffold = super::rerank::is_scaffold_text(&candidate.content);
        let mechanic = super::rerank::is_mechanic_text(&candidate.content);
        let features = feature_vector(&FeatureInput {
            cosine: Some(f64::from(candidate.raw_score)),
            decayed_score: Some(f64::from(candidate.final_score)),
            recency,
            graph_proximity: None,
            baseline_score: Some(f64::from(candidate.final_score)),
            source_type: &candidate.source,
            intent,
            author: (candidate.min_trust >= crate::provenance::TrustTier::UserHistory)
                .then_some("user"),
            is_scaffold: scaffold,
            is_mechanic: mechanic,
            supersedes: false,
            shown_rank_percentile: None,
            impression_size: None,
            legacy: None,
        });
        let mut residual = bounded_residual(model.probability(&features)?);
        if scaffold
            || mechanic
            || super::rerank::is_poison_content(candidate.min_trust, &candidate.content)
        {
            residual = residual.min(0.0);
        }
        scored.push((index, f64::from(candidate.final_score) + residual));
    }
    scored.sort_by(|left, right| {
        right
            .1
            .partial_cmp(&left.1)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    Some(
        scored
            .into_iter()
            .map(|(index, _)| candidates[index].clone())
            .collect(),
    )
}
