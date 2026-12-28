//! Encoders on the Mac's GPU, built as MPSGraphs.
//!
//! Ported from funes 1.14.0 (https://github.com/huggingface/funes), file
//! `src/inference/metal.rs`, licensed under the Apache License, Version 2.0.
//! Changed here: the weights go from the file into GPU buffers in small windows,
//! so no second copy is held; only a few compiled graphs are kept; a start or a
//! call that fails is an error for the caller, which decides what runs instead.
//!
//! This file holds what both encoders share: the device, the weights resident
//! on it in 16-bit floats, and the graph compiled for each pair of batch size
//! and padded length, while the weights load or the first time it is needed.
//! All graphs read the same weight buffers. The re-ranker is in [`rerank`], the embedder in [`embed`].

#[path = "metal_embed.rs"]
pub mod embed;
#[path = "metal_rerank.rs"]
pub mod rerank;

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::os::unix::fs::FileExt;
use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::ptr::NonNull;
use std::sync::Mutex;

use anyhow::{anyhow, bail, ensure, Context, Result};
use half::f16;
use half::slice::HalfFloatSliceExt;
use objc2::exception::{catch, Exception};
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::ProtocolObject;
use objc2::{sel, AnyThread};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSNumber, NSObjectProtocol};
use objc2_metal::{
    MTLBuffer, MTLCommandQueue, MTLCreateSystemDefaultDevice, MTLDevice, MTLResourceOptions,
};
use objc2_metal_performance_shaders::MPSDataType;
use objc2_metal_performance_shaders_graph::{
    MPSGraph, MPSGraphCompilationDescriptor, MPSGraphDevice, MPSGraphExecutable,
    MPSGraphOptimization, MPSGraphShapedType, MPSGraphTensor, MPSGraphTensorData,
};
use tokenizers::Encoding;

/// The norms' small number. The models' files say 1e-12, which 16 bits cannot
/// hold; funes uses this one on every backend.
const EPS: f32 = 1e-5;
/// Most tokens of one input.
const MAX_LEN: usize = 512;
/// Added to the score of a key that must not be seen: far below any real score
/// and inside the range of 16 bits, even twice.
const MASKED: f32 = -30_000.0;
/// Numbers read from the weight file at a time.
const WINDOW: usize = 1 << 18;

type Tensor = Retained<MPSGraphTensor>;

/// Whether this Mac can run the graphs, or what is missing.
pub fn usable() -> Result<()> {
    Gpu::start(1).map(|_| ())
}

fn shape(dims: &[usize]) -> Retained<NSArray<NSNumber>> {
    let dims: Vec<Retained<NSNumber>> = dims
        .iter()
        .map(|&dim| NSNumber::new_isize(dim as isize))
        .collect();
    NSArray::from_retained_slice(&dims)
}

fn half_bytes(values: &[f32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|x| f16::from_f32(*x).to_le_bytes())
        .collect()
}

/// An Objective-C exception as an error. MPSGraph raises one for a shape or an
/// operation the device refuses; uncaught it would end the process.
fn raised(e: Option<Retained<Exception>>) -> anyhow::Error {
    match e {
        Some(e) => anyhow!("MPSGraph raised: {e}"),
        None => anyhow!("MPSGraph raised an exception"),
    }
}

/// What a compiled graph wants at each input, in its own order.
enum Feed {
    Ids,
    Mask,
    Weight(String),
}

struct Compiled {
    run: Retained<MPSGraphExecutable>,
    feeds: Vec<Feed>,
}

// SAFETY: a compiled graph belongs to no thread. It is made on one and then
// used only through `&mut Gpu`, so by one at a time.
unsafe impl Send for Compiled {}

/// Writes an encoder's operations into a graph and gives its result.
type Build = fn(&Inputs<'_>) -> Result<Tensor>;

/// What an encoder is built from, for `rows` inputs of `width` tokens.
struct Inputs<'a> {
    graph: &'a MPSGraph,
    /// Token ids, `rows * width` whole numbers.
    ids: &'a MPSGraphTensor,
    /// 1 for a real token and 0 for padding, `[rows, width]`.
    mask: &'a MPSGraphTensor,
    /// A weight by its name in the file.
    weight: &'a dyn Fn(&str) -> Result<Tensor>,
    rows: usize,
    width: usize,
}

struct Gpu {
    metal: Retained<ProtocolObject<dyn MTLDevice>>,
    device: Retained<MPSGraphDevice>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    /// The shape each weight has in the graph.
    shapes: HashMap<String, Vec<usize>>,
    /// The weights' data on the GPU.
    weights: HashMap<String, Retained<MPSGraphTensorData>>,
    /// The buffers that data reads. MPSGraph does not say it keeps them.
    buffers: Vec<Retained<ProtocolObject<dyn MTLBuffer>>>,
    /// The compiled graphs by batch and width, the one used last at the end.
    /// Each keeps working memory on the GPU, so at most `held` stay.
    graphs: Vec<((usize, usize), Compiled)>,
    held: usize,
}

// SAFETY: the Metal device and queue may be used from any thread. Everything
// else is touched only through `&mut self`, so moving it shares nothing.
unsafe impl Send for Gpu {}

impl Gpu {
    fn start(held: usize) -> Result<Self> {
        let metal = MTLCreateSystemDefaultDevice().context("no Metal device")?;
        let attention = sel!(scaledDotProductAttentionWithQueryTensor:keyTensor:valueTensor:maskTensor:scale:name:);
        if !unsafe { MPSGraph::new() }.respondsToSelector(attention) {
            bail!("this macOS has no fused attention for MPSGraph (15 or later has it)");
        }
        let queue = metal.newCommandQueue().context("no Metal command queue")?;
        let device = unsafe { MPSGraphDevice::deviceWithMTLDevice(&metal) };
        Ok(Self {
            metal,
            device,
            queue,
            shapes: HashMap::new(),
            weights: HashMap::new(),
            buffers: Vec::new(),
            graphs: Vec::new(),
            held,
        })
    }

    /// Put `stored` on the GPU in 16 bits, turned where `turns` says so, and
    /// compile the graphs of `sizes` meanwhile: those need only the shapes.
    /// Somebody waits for this, so both are spread over threads.
    fn load(
        &mut self,
        file: &File,
        stored: Vec<Stored>,
        turns: impl Fn(&Stored) -> bool,
        sizes: &[(usize, usize)],
        build: Build,
    ) -> Result<()> {
        let mut buffers = Vec::with_capacity(stored.len());
        let mut pieces = Vec::new();
        for tensor in stored {
            let buffer = self
                .metal
                .newBufferWithLength_options(
                    2 * tensor.len(),
                    MTLResourceOptions::StorageModeShared,
                )
                .with_context(|| format!("no Metal buffer for {}", tensor.name))?;
            // SAFETY: the buffer is shared memory of that many 16-bit numbers,
            // starts on a page and outlives the pieces, and until they are done
            // nothing else reads or writes it.
            let to = unsafe {
                std::slice::from_raw_parts_mut(
                    buffer.contents().cast::<f16>().as_ptr(),
                    tensor.len(),
                )
            };
            let turn = turns(&tensor);
            pieces.extend(tensor.pieces(to, turn));
            let mut dims = tensor.dims;
            if turn {
                dims.reverse();
            }
            self.shapes.insert(tensor.name.clone(), dims);
            buffers.push((tensor.name, buffer));
        }
        let next = Mutex::new(pieces.into_iter());
        let fill = || -> Result<()> {
            loop {
                let piece = next.lock().map_err(|_| anyhow!("weight pieces"))?.next();
                let Some(piece) = piece else { return Ok(()) };
                piece.fill(file)?;
            }
        };
        let shapes = &self.shapes;
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get().min(8));
        let graphs = std::thread::scope(|scope| -> Result<Vec<_>> {
            let graphs: Vec<_> = sizes
                .iter()
                .map(|&size| scope.spawn(move || Ok((size, compiled(shapes, size, build)?))))
                .collect();
            let others: Vec<_> = (1..threads).map(|_| scope.spawn(fill)).collect();
            let mut done = fill();
            for other in others {
                done = done.and(other.join().unwrap_or_else(|_| bail!("a load stopped")));
            }
            done?;
            graphs
                .into_iter()
                .map(|graph| graph.join().unwrap_or_else(|_| bail!("a compile stopped")))
                .collect()
        })?;
        self.graphs.extend(graphs);
        for (name, buffer) in buffers {
            let data = autoreleasepool(|_| unsafe {
                MPSGraphTensorData::initWithMTLBuffer_shape_dataType(
                    MPSGraphTensorData::alloc(),
                    &buffer,
                    &shape(&self.shapes[&name]),
                    MPSDataType::Float16,
                )
            });
            self.buffers.push(buffer);
            self.weights.insert(name, data);
        }
        Ok(())
    }

    /// Run the encoder `build` makes over one [`Block`] and give the first
    /// `out` numbers of its result, in 32 bits.
    fn run(&mut self, block: &Block, out: usize, build: Build) -> Result<Vec<f32>> {
        let key = (block.rows, block.width);
        let known = self.graphs.iter().position(|(held, _)| *held == key);
        let entry = match known {
            Some(at) => self.graphs.remove(at),
            None => (key, compiled(&self.shapes, key, build)?),
        };
        self.graphs.push(entry);
        if self.graphs.len() > self.held.max(1) {
            self.graphs.remove(0);
        }
        let (_, compiled) = self.graphs.last().context("a compiled graph")?;
        let run = || {
            autoreleasepool(|_| unsafe {
                let tensor = |bytes: Vec<u8>, dims: &[usize], kind: MPSDataType| {
                    MPSGraphTensorData::initWithDevice_data_shape_dataType(
                        MPSGraphTensorData::alloc(),
                        &self.device,
                        &NSData::with_bytes(&bytes),
                        &shape(dims),
                        kind,
                    )
                };
                let ids = block.ids.iter().flat_map(|id| id.to_le_bytes()).collect();
                let ids = tensor(ids, &[key.0 * key.1], MPSDataType::Int32);
                let mask = half_bytes(&block.mask);
                let mask = tensor(mask, &[key.0, key.1], MPSDataType::Float16);
                let inputs: Vec<&MPSGraphTensorData> = compiled
                    .feeds
                    .iter()
                    .map(|feed| match feed {
                        Feed::Ids => &*ids,
                        Feed::Mask => &*mask,
                        Feed::Weight(name) => &*self.weights[name],
                    })
                    .collect();
                let results = compiled
                    .run
                    .runWithMTLCommandQueue_inputsArray_resultsArray_executionDescriptor(
                        &self.queue,
                        &NSArray::from_slice(&inputs),
                        None,
                        None,
                    );
                let first = results.firstObject().context("the GPU gave no result")?;
                let mut numbers = vec![0f32; out];
                first.mpsndarray().readBytes_strideBytes(
                    NonNull::new_unchecked(numbers.as_mut_ptr().cast()),
                    std::ptr::null_mut(),
                );
                Ok(numbers)
            })
        };
        catch(AssertUnwindSafe(run)).map_err(raised)?
    }
}

/// The graph `build` makes for `rows` inputs of `width` tokens, compiled for
/// the system's GPU. `shapes` holds the shape of each weight.
fn compiled(
    shapes: &HashMap<String, Vec<usize>>,
    (rows, width): (usize, usize),
    build: Build,
) -> Result<Compiled> {
    let compile = || autoreleasepool(|_| compile(shapes, rows, width, build));
    catch(AssertUnwindSafe(compile)).map_err(raised)?
}

fn compile(
    shapes: &HashMap<String, Vec<usize>>,
    rows: usize,
    width: usize,
    build: Build,
) -> Result<Compiled> {
    let metal = MTLCreateSystemDefaultDevice().context("no Metal device")?;
    let device = unsafe { MPSGraphDevice::deviceWithMTLDevice(&metal) };
    let graph = unsafe { MPSGraph::new() };
    let asked: RefCell<Vec<(Tensor, String)>> = RefCell::new(Vec::new());
    let weight = |name: &str| -> Result<Tensor> {
        let dims = shapes
            .get(name)
            .with_context(|| format!("the model has no {name}"))?;
        let place = unsafe {
            graph.placeholderWithShape_dataType_name(Some(&shape(dims)), MPSDataType::Float16, None)
        };
        asked.borrow_mut().push((place.clone(), name.to_owned()));
        Ok(place)
    };
    unsafe {
        let ids = graph.placeholderWithShape_dataType_name(
            Some(&shape(&[rows * width])),
            MPSDataType::Int32,
            None,
        );
        let mask = graph.placeholderWithShape_dataType_name(
            Some(&shape(&[rows, width])),
            MPSDataType::Float16,
            None,
        );
        let out = build(&Inputs {
            graph: &graph,
            ids: &ids,
            mask: &mask,
            weight: &weight,
            rows,
            width,
        })?;
        let asked = asked.into_inner();
        let mut keys: Vec<&MPSGraphTensor> = vec![&ids, &mask];
        keys.extend(asked.iter().map(|(place, _)| &**place));
        let types: Vec<Retained<MPSGraphShapedType>> = keys
            .iter()
            .map(|key| {
                MPSGraphShapedType::initWithShape_dataType(
                    MPSGraphShapedType::alloc(),
                    key.shape().as_deref(),
                    key.dataType(),
                )
            })
            .collect();
        let types: Vec<&MPSGraphShapedType> = types.iter().map(|kind| &**kind).collect();
        let how = MPSGraphCompilationDescriptor::new();
        // Level 1 also tries the Neural Engine: seconds of compiling for no
        // gain, as funes measured.
        how.setOptimizationLevel(MPSGraphOptimization::Level0);
        let run = graph
            .compileWithDevice_feeds_targetTensors_targetOperations_compilationDescriptor(
                Some(&device),
                &NSDictionary::from_slices(&keys, &types),
                &NSArray::from_slice(&[&*out]),
                None,
                Some(&how),
            );
        let order = run.feedTensors().context("the graph lists no inputs")?;
        let mut feeds = Vec::with_capacity(order.count());
        for input in order.iter() {
            feeds.push(if *input == *ids {
                Feed::Ids
            } else if *input == *mask {
                Feed::Mask
            } else {
                let known = asked.iter().find(|(place, _)| **place == *input);
                let (_, name) = known.context("the graph wants an unknown input")?;
                Feed::Weight(name.clone())
            });
        }
        Ok(Compiled { run, feeds })
    }
}

/// The operations both encoders use, by short names.
struct Ops<'a>(&'a MPSGraph);

impl Ops<'_> {
    fn add(&self, x: &MPSGraphTensor, y: &MPSGraphTensor) -> Tensor {
        unsafe {
            self.0
                .additionWithPrimaryTensor_secondaryTensor_name(x, y, None)
        }
    }

    fn mul(&self, x: &MPSGraphTensor, y: &MPSGraphTensor) -> Tensor {
        unsafe {
            self.0
                .multiplicationWithPrimaryTensor_secondaryTensor_name(x, y, None)
        }
    }

    fn product(&self, x: &MPSGraphTensor, y: &MPSGraphTensor) -> Tensor {
        unsafe {
            self.0
                .matrixMultiplicationWithPrimaryTensor_secondaryTensor_name(x, y, None)
        }
    }

    fn reshape(&self, x: &MPSGraphTensor, dims: &[usize]) -> Tensor {
        unsafe { self.0.reshapeTensor_withShape_name(x, &shape(dims), None) }
    }

    fn cast(&self, x: &MPSGraphTensor, to: MPSDataType) -> Tensor {
        unsafe { self.0.castTensor_toType_name(x, to, None) }
    }

    fn slice(&self, x: &MPSGraphTensor, dim: usize, start: usize, len: usize) -> Tensor {
        unsafe {
            self.0.sliceTensor_dimension_start_length_name(
                x,
                dim,
                start as isize,
                len as isize,
                None,
            )
        }
    }

    /// `[rows, width, heads, size]` to `[rows, heads, width, size]`, or back.
    fn swap_heads(&self, x: &MPSGraphTensor) -> Tensor {
        unsafe {
            self.0
                .transposeTensor_permutation_name(x, &shape(&[0, 2, 1, 3]), None)
        }
    }

    fn scalar(&self, value: f64, kind: MPSDataType) -> Tensor {
        unsafe { self.0.constantWithScalar_dataType(value, kind) }
    }

    fn constant(&self, bytes: Vec<u8>, dims: &[usize], kind: MPSDataType) -> Tensor {
        unsafe {
            self.0
                .constantWithData_shape_dataType(&NSData::with_bytes(&bytes), &shape(dims), kind)
        }
    }

    /// The rows of `table` that `ids` name.
    fn rows_of(&self, table: &MPSGraphTensor, ids: &MPSGraphTensor) -> Tensor {
        unsafe {
            self.0
                .gatherWithUpdatesTensor_indicesTensor_axis_batchDimensions_name(
                    table, ids, 0, 0, None,
                )
        }
    }

    fn norm(
        &self,
        x: &MPSGraphTensor,
        gamma: &MPSGraphTensor,
        beta: Option<&MPSGraphTensor>,
    ) -> Tensor {
        let last = shape(&[1]);
        unsafe {
            let mean = self.0.meanOfTensor_axes_name(x, &last, None);
            let variance = self
                .0
                .varianceOfTensor_meanTensor_axes_name(x, &mean, &last, None);
            self.0
                .normalizationWithTensor_meanTensor_varianceTensor_gammaTensor_betaTensor_epsilon_name(
                    x,
                    &mean,
                    &variance,
                    Some(gamma),
                    beta,
                    EPS,
                    None,
                )
        }
    }

    /// Attention over `[rows, heads, width, size]`, `bias` added to its scores.
    fn attend(
        &self,
        [q, k, v]: [&MPSGraphTensor; 3],
        bias: &MPSGraphTensor,
        size: usize,
    ) -> Tensor {
        unsafe {
            self.0
                .scaledDotProductAttentionWithQueryTensor_keyTensor_valueTensor_maskTensor_scale_name(
                    q,
                    k,
                    v,
                    Some(bias),
                    1.0 / (size as f32).sqrt(),
                    None,
                )
        }
    }

    /// The exact GELU, `0.5 x (1 + erf(x / sqrt 2))`, in 16 bits.
    fn gelu(&self, x: &MPSGraphTensor) -> Tensor {
        let number = |value| self.scalar(value, MPSDataType::Float16);
        let inner = self.mul(x, &number(std::f64::consts::FRAC_1_SQRT_2));
        let erf = unsafe { self.0.erfWithTensor_name(&inner, None) };
        let both = self.mul(x, &self.add(&erf, &number(1.0)));
        self.mul(&both, &number(0.5))
    }

    /// What is added to a padded key's score: `[rows, 1, 1, width]`.
    fn padding(&self, input: &Inputs<'_>) -> Tensor {
        let number = |value| self.scalar(value, MPSDataType::Float16);
        let off = self.add(input.mask, &number(-1.0));
        let bias = self.mul(&off, &number(f64::from(-MASKED)));
        self.reshape(&bias, &[input.rows, 1, 1, input.width])
    }

    /// The mean of the real tokens of `x`, `[rows, width, size]` in 32 bits.
    fn mean(&self, x: &MPSGraphTensor, input: &Inputs<'_>, size: usize) -> Tensor {
        let real = self.reshape(input.mask, &[input.rows, input.width, 1]);
        let real = self.cast(&real, MPSDataType::Float32);
        let axis = shape(&[1]);
        unsafe {
            let sum =
                self.0
                    .reductionSumWithTensor_axes_name(&self.mul(x, &real), Some(&axis), None);
            let count = self
                .0
                .reductionSumWithTensor_axes_name(&real, Some(&axis), None);
            let mean = self
                .0
                .divisionWithPrimaryTensor_secondaryTensor_name(&sum, &count, None);
            self.reshape(&mean, &[input.rows, size])
        }
    }
}

/// One 32-bit tensor of a safetensors file.
struct Stored {
    name: String,
    dims: Vec<usize>,
    /// Where its first byte stands in the file.
    at: u64,
}

impl Stored {
    fn len(&self) -> usize {
        self.dims.iter().product()
    }

    /// The work of putting it into `to`. One to turn stays whole.
    fn pieces<'a>(&self, to: &'a mut [f16], turn: bool) -> Vec<Piece<'a>> {
        let (size, input) = match self.dims[..] {
            [_, input] if turn => (to.len(), Some(input)),
            _ => (WINDOW, None),
        };
        to.chunks_mut(size.max(1))
            .enumerate()
            .map(|(n, to)| Piece {
                at: self.at + 4 * (n * size) as u64,
                to,
                input,
            })
            .collect()
    }
}

/// Numbers of the file and their place on the GPU.
struct Piece<'a> {
    at: u64,
    to: &'a mut [f16],
    /// The length of a line in the file, for a weight to turn.
    input: Option<usize>,
}

impl Piece<'_> {
    fn fill(self, file: &File) -> Result<()> {
        let mut values = numbers(file, self.at, self.to.len())?;
        if let Some(input) = self.input {
            values = turned(&values, values.len() / input.max(1), input);
        }
        self.to.convert_from_f32_slice(&values);
        Ok(())
    }
}

/// `len` 32-bit numbers of the file from byte `at` on.
fn numbers(file: &File, at: u64, len: usize) -> Result<Vec<f32>> {
    let mut bytes = vec![0u8; 4 * len];
    file.read_exact_at(&mut bytes, at)?;
    let parts = bytes.as_chunks::<4>().0.iter();
    Ok(parts.map(|b| f32::from_le_bytes(*b)).collect())
}

/// The 32-bit tensors of a safetensors file, in the order they stand in it.
/// Tensors of another kind (a table of positions, say) are left out.
fn tensors(path: &Path) -> Result<(File, Vec<Stored>)> {
    let mut file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let size = file.metadata()?.len();
    let mut len = [0u8; 8];
    file.read_exact(&mut len)?;
    let len = u64::from_le_bytes(len);
    ensure!(
        len < 100_000_000 && len + 8 <= size,
        "{} has no sound header",
        path.display()
    );
    let mut head = vec![0u8; usize::try_from(len)?];
    file.read_exact(&mut head)?;
    let head: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(&head)?;
    let mut tensors = Vec::new();
    for (name, info) in head {
        if name == "__metadata__" || info["dtype"] != "F32" {
            continue;
        }
        let numbers = |value: &serde_json::Value| -> Option<Vec<usize>> {
            let items = value.as_array()?.iter();
            items
                .map(|n| n.as_u64().and_then(|n| usize::try_from(n).ok()))
                .collect()
        };
        let dims = numbers(&info["shape"]).context("a tensor without a shape")?;
        let place = numbers(&info["data_offsets"]).context("a tensor without a place")?;
        let [start, stop] = place[..] else {
            bail!("{name} has no sound place");
        };
        ensure!(
            start <= stop
                && stop as u64 + 8 + len <= size
                && stop - start == 4 * dims.iter().product::<usize>(),
            "{name} has no sound place"
        );
        let at = 8 + len + start as u64;
        tensors.push(Stored { name, dims, at });
    }
    tensors.sort_by_key(|tensor| tensor.at);
    Ok((file, tensors))
}

/// A linear layer's weight, `[out, in]` in the file, as `[in, out]`: the graph
/// then multiplies without turning it on every run.
fn turned(values: &[f32], out: usize, input: usize) -> Vec<f32> {
    let mut to = vec![0f32; out * input];
    for (row, line) in values.chunks_exact(input).enumerate() {
        for (column, value) in line.iter().enumerate() {
            to[column * out + row] = *value;
        }
    }
    to
}

/// A group of inputs laid out for one run.
struct Block {
    rows: usize,
    width: usize,
    ids: Vec<i32>,
    mask: Vec<f32>,
}

impl Block {
    /// `rows` rows, a short group filled with empty ones, and a width that is
    /// the longest input rounded up to a multiple of `step`: few graphs then
    /// serve all calls.
    fn of(inputs: &[Encoding], group: &[usize], rows: usize, step: usize) -> Self {
        let longest = group.iter().map(|&at| inputs[at].len()).max().unwrap_or(1);
        let width = (longest.div_ceil(step).max(1) * step).min(MAX_LEN);
        let mut ids = vec![0i32; rows * width];
        let mut mask = vec![0f32; rows * width];
        for (row, &at) in group.iter().enumerate() {
            for (place, &id) in inputs[at].get_ids().iter().take(width).enumerate() {
                ids[row * width + place] = id as i32;
                mask[row * width + place] = 1.0;
            }
        }
        Self {
            rows,
            width,
            ids,
            mask,
        }
    }
}

/// The places of `inputs` from the shortest to the longest.
fn by_length(inputs: &[Encoding]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..inputs.len()).collect();
    order.sort_by_key(|&at| inputs[at].len());
    order
}

#[cfg(test)]
#[path = "metal_tests.rs"]
mod tests;
