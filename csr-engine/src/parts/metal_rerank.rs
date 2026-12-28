//! gte-reranker-modernbert-base on the Mac's GPU.
//!
//! Ported from funes 1.14.0 (https://github.com/huggingface/funes), files
//! `src/inference/metal/modernbert.rs` and `src/inference/blas/modernbert.rs`,
//! licensed under the Apache License, Version 2.0. Changed here: smaller groups
//! and wider length steps, which hold less memory.
//!
//! Products and attention run in 16-bit floats, the residual stream and its
//! norms in 32: the stream grows over the 22 layers and 16 bits would round away
//! what a layer adds. The small head after the mean runs on the CPU in 32 bits.

use std::collections::HashMap;
use std::path::Path;

use anyhow::{anyhow, ensure, Result};
use objc2_foundation::NSArray;
use objc2_metal_performance_shaders::MPSDataType;
use objc2_metal_performance_shaders_graph::MPSGraphTensor;
use tokenizers::{EncodeInput, Tokenizer};

use super::{
    by_length, half_bytes, numbers, tensors, Block, Gpu, Inputs, Ops, Stored, Tensor, EPS, MASKED,
    MAX_LEN,
};

const H: usize = 768;
const HEADS: usize = 12;
const HD: usize = H / HEADS;
/// The feed-forward projects to twice this: a GELU half and a gate half.
const FFN: usize = 1152;
const LAYERS: usize = 22;
/// How far a window layer sees on each side.
const HALF_WINDOW: usize = 64;
const FULL_THETA: f32 = 160_000.0;
const WINDOW_THETA: f32 = 10_000.0;
/// Pairs of one run, and the step padded lengths are rounded up to: a graph is
/// compiled for each length, so there are four. Measured on an M3 Ultra over
/// 30 pairs of public passages: 0.21 s typical and 1.1 GB at the most. Groups
/// of 8 took 0.20 s and 1.3 GB; steps of 32 needed 15 graphs and 2.3 GB.
const GROUP: usize = 4;
const STEP: usize = 128;

const DENSE: &str = "head.dense.weight";
const HEAD_NORM: &str = "head.norm.weight";
const OUT_WEIGHT: &str = "classifier.weight";
const OUT_BIAS: &str = "classifier.bias";

/// The cosines and sines of each position across a head.
fn rotation(theta: f32, width: usize) -> (Vec<f32>, Vec<f32>) {
    let steps: Vec<f32> = (0..HD / 2)
        .map(|i| 1.0 / theta.powf((2 * i) as f32 / HD as f32))
        .collect();
    let angles = |of: fn(f32) -> f32| -> Vec<f32> {
        (0..width)
            .flat_map(|at| {
                let row: Vec<f32> = steps.iter().map(|step| of(at as f32 * step)).collect();
                // A head's numbers i and i + HD/2 turn together.
                [row.clone(), row].concat()
            })
            .collect()
    };
    (angles(f32::cos), angles(f32::sin))
}

/// ModernBERT's encoder and the mean over the real tokens, in 32 bits.
fn encoder(input: &Inputs<'_>) -> Result<Tensor> {
    let (narrow, wide) = (MPSDataType::Float16, MPSDataType::Float32);
    let (g, rows, width) = (Ops(input.graph), input.rows, input.width);
    let weight = input.weight;
    let norm = |x: &MPSGraphTensor, name: &str| -> Result<Tensor> {
        Ok(g.norm(x, &g.cast(&*weight(name)?, wide), None))
    };

    let table = weight("model.embeddings.tok_embeddings.weight")?;
    let embedded = g.cast(&g.rows_of(&table, input.ids), wide);
    let mut x = norm(&embedded, "model.embeddings.norm.weight")?;

    // Padding is masked for every layer, keys outside the window for the
    // window layers as well.
    let padding = g.padding(input);
    let band: Vec<f32> = (0..width)
        .flat_map(|at| (0..width).map(move |key| at.abs_diff(key)))
        .map(|far| if far <= HALF_WINDOW { 0.0 } else { MASKED })
        .collect();
    let band = g.constant(half_bytes(&band), &[1, 1, width, width], narrow);
    let windowed = g.add(&padding, &band);
    let turns = |theta: f32| {
        let (cos, sin) = rotation(theta, width);
        let of = |values: Vec<f32>| {
            let bytes = values.iter().flat_map(|v| v.to_le_bytes()).collect();
            g.constant(bytes, &[width, HD], wide)
        };
        (of(cos), of(sin))
    };
    let (full_turns, window_turns) = (turns(FULL_THETA), turns(WINDOW_THETA));
    let rotate = |x: &MPSGraphTensor, (cos, sin): &(Tensor, Tensor)| {
        let x = g.cast(x, wide);
        let (first, second) = (g.slice(&x, 3, 0, HD / 2), g.slice(&x, 3, HD / 2, HD / 2));
        let turned = unsafe {
            let minus = input.graph.negativeWithTensor_name(&second, None);
            let halves = NSArray::from_slice(&[&*minus, &*first]);
            input.graph.concatTensors_dimension_name(&halves, 3, None)
        };
        g.cast(&g.add(&g.mul(&x, cos), &g.mul(&turned, sin)), narrow)
    };

    for layer in 0..LAYERS {
        let name = |part: &str| format!("model.layers.{layer}.{part}.weight");
        // The first layer reads the embeddings, which are normalized already.
        let h = if layer == 0 {
            g.cast(&x, narrow)
        } else {
            g.cast(&*norm(&x, &name("attn_norm"))?, narrow)
        };
        let qkv = g.product(&h, &*weight(&name("attn.Wqkv"))?);
        let part = |i: usize| {
            let part = g.slice(&qkv, 1, i * H, H);
            g.swap_heads(&g.reshape(&part, &[rows, width, HEADS, HD]))
        };
        // Every third layer sees the whole pair.
        let (turn, bias) = if layer % 3 == 0 {
            (&full_turns, &padding)
        } else {
            (&window_turns, &windowed)
        };
        let (q, k, v) = (rotate(&part(0), turn), rotate(&part(1), turn), part(2));
        let seen = g.swap_heads(&g.attend([&q, &k, &v], bias, HD));
        let seen = g.reshape(&seen, &[rows * width, H]);
        let out = g.product(&seen, &*weight(&name("attn.Wo"))?);
        x = g.add(&x, &g.cast(&out, wide));

        let h = g.cast(&*norm(&x, &name("mlp_norm"))?, narrow);
        let inner = g.product(&h, &*weight(&name("mlp.Wi"))?);
        let (value, gate) = (g.slice(&inner, 1, 0, FFN), g.slice(&inner, 1, FFN, FFN));
        let out = g.product(&g.mul(&g.gelu(&value), &gate), &*weight(&name("mlp.Wo"))?);
        x = g.add(&x, &g.cast(&out, wide));
    }
    let x = g.reshape(&*norm(&x, "model.final_norm.weight")?, &[rows, width, H]);
    Ok(g.mean(&x, input, H))
}

/// The exact GELU, `0.5 x (1 + erf(x / sqrt 2))`.
fn gelu(x: f32) -> f32 {
    let z = f64::from(x) / std::f64::consts::SQRT_2;
    // Abramowitz and Stegun 7.1.26; its error is under 1.5e-7.
    let t = 1.0 / (1.0 + 0.327_591_1 * z.abs());
    let series = t
        * (0.254_829_592
            + t * (-0.284_496_736
                + t * (1.421_413_741 + t * (-1.453_152_027 + t * 1.061_405_429))));
    let erf = (1.0 - series * (-z * z).exp()).copysign(z);
    (0.5 * f64::from(x) * (1.0 + erf)) as f32
}

/// The model on the GPU.
pub struct MetalReranker {
    tokenizer: Tokenizer,
    gpu: Gpu,
    head: HashMap<String, Vec<f32>>,
}

impl MetalReranker {
    /// `tokenizer` cuts a pair to at most 512 tokens and does not pad. Fails
    /// where no GPU can run the graph, or the weights cannot be read.
    pub fn load(weights: &Path, tokenizer: Tokenizer) -> Result<Self> {
        let mut gpu = Gpu::start(MAX_LEN / STEP)?;
        let (file, stored) = tensors(weights)?;
        let (last, body): (Vec<_>, Vec<_>) = stored.into_iter().partition(|tensor| {
            tensor.name.starts_with("head.") || tensor.name.starts_with("classifier.")
        });
        let mut head = HashMap::new();
        for tensor in last {
            let values = numbers(&file, tensor.at, tensor.len())?;
            head.insert(tensor.name, values);
        }
        for (name, len) in [
            (DENSE, H * H),
            (HEAD_NORM, H),
            (OUT_WEIGHT, H),
            (OUT_BIAS, 1),
        ] {
            let held = head.get(name).map_or(0, Vec::len);
            ensure!(held == len, "{name} holds {held} numbers, not {len}");
        }
        let turns =
            |tensor: &Stored| tensor.dims.len() == 2 && !tensor.name.contains("tok_embeddings");
        let sizes: Vec<_> = (1..=MAX_LEN / STEP).map(|n| (GROUP, n * STEP)).collect();
        gpu.load(&file, body, turns, &sizes, encoder)?;
        Ok(Self {
            tokenizer,
            gpu,
            head,
        })
    }

    /// One raw score for each text, in order.
    pub fn score(&mut self, question: &str, texts: &[&str]) -> Result<Vec<f32>> {
        let pairs: Vec<EncodeInput> = texts
            .iter()
            .map(|text| EncodeInput::Dual(question.into(), (*text).into()))
            .collect();
        let pairs = self
            .tokenizer
            .encode_batch(pairs, true)
            .map_err(|e| anyhow!("tokenize: {e}"))?;
        let mut scores = vec![0f32; pairs.len()];
        for group in by_length(&pairs).chunks(GROUP) {
            let block = Block::of(&pairs, group, GROUP, STEP);
            let means = self.gpu.run(&block, GROUP * H, encoder)?;
            for (&at, mean) in group.iter().zip(means.as_chunks::<H>().0) {
                scores[at] = self.logit(mean);
            }
        }
        Ok(scores)
    }

    /// The classifier: a dense layer, GELU, a norm and one weighted sum.
    fn logit(&self, state: &[f32]) -> f32 {
        let weight = |name: &str| self.head[name].as_slice();
        let sum = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f32>();
        let dense: Vec<f32> = weight(DENSE)
            .as_chunks::<H>()
            .0
            .iter()
            .map(|row| gelu(sum(row, state)))
            .collect();
        let mean = dense.iter().sum::<f32>() / H as f32;
        let spread = dense.iter().map(|x| (x - mean) * (x - mean)).sum::<f32>() / H as f32;
        let scale = 1.0 / (spread + EPS).sqrt();
        let normed: Vec<f32> = dense
            .iter()
            .zip(weight(HEAD_NORM))
            .map(|(x, gamma)| (x - mean) * scale * gamma)
            .collect();
        sum(&normed, weight(OUT_WEIGHT)) + weight(OUT_BIAS)[0]
    }
}
