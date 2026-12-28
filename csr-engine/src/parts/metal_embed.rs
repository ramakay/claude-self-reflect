//! The small BERT embedders on the Mac's GPU, for building an index.
//!
//! Ported from funes 1.14.0 (https://github.com/huggingface/funes), file
//! `src/inference/metal/bert.rs`, licensed under the Apache License, Version
//! 2.0. Changed here: the number of layers is read from the file, so MiniLM runs
//! as well as bge-small and e5-small; the length step is wider.

use std::path::Path;

use anyhow::{anyhow, ensure, Result};
use objc2_metal_performance_shaders::MPSDataType;
use objc2_metal_performance_shaders_graph::MPSGraphTensor;
use tokenizers::Tokenizer;

use super::{by_length, tensors, Block, Build, Gpu, Inputs, Ops, Stored, Tensor, MAX_LEN};
use crate::embeddings::onnx_embed::l2_normalize;

const H: usize = 384;
const HEADS: usize = 12;
const HD: usize = H / HEADS;
/// Texts of one run. Fewer leave the GPU idle between runs.
const GROUP: usize = 64;
const STEP: usize = 64;

/// One encoder for each number of layers: a graph is built by a plain function.
fn encoder<const LAYERS: usize, const FIRST: bool>(input: &Inputs<'_>) -> Result<Tensor> {
    let (g, rows, width) = (Ops(input.graph), input.rows, input.width);
    let weight = input.weight;
    let norm = |x: &MPSGraphTensor, name: &str| -> Result<Tensor> {
        let gamma = weight(&format!("{name}.LayerNorm.weight"))?;
        let beta = weight(&format!("{name}.LayerNorm.bias"))?;
        Ok(g.norm(x, &gamma, Some(&beta)))
    };
    // A word, its position and the first kind of token.
    let words = weight("embeddings.word_embeddings.weight")?;
    let places = weight("embeddings.position_embeddings.weight")?;
    let kinds = weight("embeddings.token_type_embeddings.weight")?;
    let word = g.reshape(&g.rows_of(&words, input.ids), &[rows, width, H]);
    let x = g.add(&word, &g.slice(&places, 0, 0, width));
    let x = g.add(&x, &g.slice(&kinds, 0, 0, 1));
    let mut x = norm(&g.reshape(&x, &[rows * width, H]), "embeddings")?;
    let padding = g.padding(input);

    for layer in 0..LAYERS {
        let name = |part: &str| format!("encoder.layer.{layer}.{part}");
        let linear = |x: &MPSGraphTensor, part: &str| -> Result<Tensor> {
            let y = g.product(x, &*weight(&format!("{}.weight", name(part)))?);
            Ok(g.add(&y, &*weight(&format!("{}.bias", name(part)))?))
        };
        let heads = |part: &str| -> Result<Tensor> {
            let y = linear(&x, part)?;
            Ok(g.swap_heads(&g.reshape(&y, &[rows, width, HEADS, HD])))
        };
        let q = heads("attention.self.query")?;
        let k = heads("attention.self.key")?;
        let v = heads("attention.self.value")?;
        let seen = g.swap_heads(&g.attend([&q, &k, &v], &padding, HD));
        let seen = g.reshape(&seen, &[rows * width, H]);
        let out = linear(&seen, "attention.output.dense")?;
        x = norm(&g.add(&x, &out), &name("attention.output"))?;
        let inner = g.gelu(&*linear(&x, "intermediate.dense")?);
        let out = linear(&inner, "output.dense")?;
        x = norm(&g.add(&x, &out), &name("output"))?;
    }
    let x = g.cast(&g.reshape(&x, &[rows, width, H]), MPSDataType::Float32);
    Ok(if FIRST {
        g.reshape(&g.slice(&x, 1, 0, 1), &[rows, H])
    } else {
        g.mean(&x, input, H)
    })
}

/// An embedding model on the GPU.
pub struct MetalEmbedder {
    tokenizer: Tokenizer,
    gpu: Gpu,
    encoder: Build,
}

impl MetalEmbedder {
    /// `tokenizer` cuts a text to at most 512 tokens and does not pad. `first`
    /// takes the first token's state, else the mean of all.
    pub fn load(weights: &Path, tokenizer: Tokenizer, first: bool) -> Result<Self> {
        let mut gpu = Gpu::start(MAX_LEN / STEP)?;
        let (file, mut stored) = tensors(weights)?;
        // The pooler is not used.
        stored.retain(|tensor| {
            tensor.name.starts_with("embeddings.") || tensor.name.starts_with("encoder.")
        });
        let layer = |tensor: &Stored| {
            let rest = tensor.name.strip_prefix("encoder.layer.")?;
            rest.split('.').next()?.parse::<usize>().ok()
        };
        let layers = stored.iter().filter_map(layer).max().map_or(0, |n| n + 1);
        let encoder: Build = match (layers, first) {
            (12, true) => encoder::<12, true>,
            (12, false) => encoder::<12, false>,
            (6, false) => encoder::<6, false>,
            _ => anyhow::bail!("no graph for {layers} layers"),
        };
        let turns = |tensor: &Stored| tensor.dims.len() == 2 && tensor.name.starts_with("encoder.");
        gpu.load(&file, stored, turns, &[], encoder)?;
        Ok(Self {
            tokenizer,
            gpu,
            encoder,
        })
    }

    /// One vector of length 1 for each text, in order.
    pub fn embed(&mut self, texts: Vec<String>) -> Result<Vec<Vec<f32>>> {
        let inputs = self
            .tokenizer
            .encode_batch(texts, true)
            .map_err(|e| anyhow!("tokenize: {e}"))?;
        let mut vectors = vec![Vec::new(); inputs.len()];
        for group in by_length(&inputs).chunks(GROUP) {
            let block = Block::of(&inputs, group, GROUP, STEP);
            let states = self.gpu.run(&block, GROUP * H, self.encoder)?;
            for (&at, state) in group.iter().zip(states.as_chunks::<H>().0) {
                let mut vector = state.to_vec();
                ensure!(
                    vector.iter().all(|x| x.is_finite()),
                    "the GPU gave a vector that is no number"
                );
                l2_normalize(&mut vector);
                vectors[at] = vector;
            }
        }
        Ok(vectors)
    }
}
