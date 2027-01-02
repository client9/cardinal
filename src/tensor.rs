//! Stage 2.5: Windowed CoW 1D Lists (`SliceBuf`), Packed Strided N-D Tensors (`StridedBuf`),
//! Multi-Dimensional Indexing/Slicing, Structural Updates (`part`/`set_part`/`update_part`),
//! and Strictly Eager List/Matrix Generators & DAG Combinators (v0.3).

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use crate::matcher::CompiledRuleSet;
use crate::{
    DagArena, Domain, EvalError, ExprId, HeadId, ListEntry, ListId, LogicalVal, RuleId, SymId,
    Value,
};

// ============================================================================
// 1. `SliceBuf<T>`: Windowed 1D Copy-on-Write Buffer (Architecture §6.1)
// ============================================================================

/// Zero-copy 1D windowed view over an immutable/CoW `Arc<Vec<T>>` (`SPEC.md` §4.1, Architecture §6.1).
///
/// - Slicing (`xs[a..b]`, `[head, ..tail]`) clones the `Arc` and adjusts `(offset, len)` in `O(1)`.
/// - Appending at the physical tail when uniquely owned (`Arc::strong_count(&data) == 1`) mutates in-place.
/// - Mutating a shared buffer or interior sub-slice compacts *only* `data[offset..offset + len]` into
///   a fresh `Vec<T>` (`offset = 0`), preventing small views from pinning large parent allocations.
#[derive(Clone, Debug)]
pub struct SliceBuf<T> {
    pub data: Arc<Vec<T>>,
    pub offset: usize,
    pub len: usize,
}

impl<T> SliceBuf<T> {
    #[inline]
    pub fn new(vec: Vec<T>) -> Self {
        let len = vec.len();
        Self {
            data: Arc::new(vec),
            offset: 0,
            len,
        }
    }

    #[inline]
    pub fn from_arc(data: Arc<Vec<T>>, offset: usize, len: usize) -> Self {
        debug_assert!(offset.saturating_add(len) <= data.len());
        Self { data, offset, len }
    }

    #[inline]
    pub fn empty() -> Self {
        Self {
            data: Arc::new(Vec::new()),
            offset: 0,
            len: 0,
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub fn as_slice(&self) -> &[T] {
        &self.data[self.offset..self.offset + self.len]
    }

    /// Returns an `O(1)` zero-copy sub-view `self[rel_offset .. rel_offset + sub_len]`.
    #[inline]
    pub fn slice(&self, rel_offset: usize, sub_len: usize) -> Self {
        assert!(
            rel_offset.saturating_add(sub_len) <= self.len,
            "SliceBuf::slice out of bounds"
        );
        Self {
            data: Arc::clone(&self.data),
            offset: self.offset + rel_offset,
            len: sub_len,
        }
    }
}

impl<T: Clone> SliceBuf<T> {
    /// Amortized `O(1)` in-place tail append when uniquely owned at buffer end;
    /// otherwise compacts the active window `[offset..offset + len]` into a fresh `Vec<T>`.
    pub fn push(&mut self, val: T) {
        if self.offset + self.len == self.data.len() && Arc::strong_count(&self.data) == 1 {
            Arc::make_mut(&mut self.data).push(val);
            self.len += 1;
        } else {
            let mut compact = Vec::with_capacity(self.len + 1);
            compact.extend_from_slice(self.as_slice());
            compact.push(val);
            self.data = Arc::new(compact);
            self.offset = 0;
            self.len += 1;
        }
    }

    /// Returns a mutable slice over the active window. If `data` is shared (`strong_count > 1`)
    /// or `self` is a sub-slice (`offset > 0 || len < data.len()`), compacts *only* the active
    /// window `data[offset..offset + len]` into a fresh `Vec<T>` (`offset = 0`).
    pub fn make_mut_slice(&mut self) -> &mut [T] {
        if self.offset == 0 && self.len == self.data.len() && Arc::strong_count(&self.data) == 1 {
            &mut Arc::make_mut(&mut self.data)[..]
        } else {
            let compact = self.as_slice().to_vec();
            self.data = Arc::new(compact);
            self.offset = 0;
            &mut Arc::make_mut(&mut self.data)[..]
        }
    }

    #[inline]
    pub fn set_0based(&mut self, idx0: usize, val: T) {
        self.make_mut_slice()[idx0] = val;
    }
}

// ============================================================================
// 2. `StridedBuf<T>`: Packed N-D Strided Tensor Buffer (Architecture §6.2)
// ============================================================================

/// Cache-contiguous or strided view backing rectangular N-D tensors (`rank >= 2`).
///
/// Semantically transparent with nested 1-based `List`s (`SPEC.md` §4.1, Architecture §6.2):
/// - `transpose` swaps `shape` and `strides` in `O(1)` without copying `data`.
/// - `reshape` updates `shape` and `strides` in `O(1)` whenever `is_contiguous()`.
/// - Row access `M[i]` on a rank-2 row-contiguous tensor returns a zero-copy `SliceBuf<T>`.
#[derive(Clone, Debug)]
pub struct StridedBuf<T> {
    pub data: Arc<Vec<T>>,
    pub offset: usize,
    pub shape: Vec<usize>,
    pub strides: Vec<isize>,
}

impl<T> StridedBuf<T> {
    pub fn row_major_strides(shape: &[usize]) -> Vec<isize> {
        let rank = shape.len();
        if rank == 0 {
            return Vec::new();
        }
        let mut strides = vec![0isize; rank];
        strides[rank - 1] = 1;
        for ax in (0..rank - 1).rev() {
            strides[ax] = strides[ax + 1].saturating_mul(shape[ax + 1] as isize);
        }
        strides
    }

    pub fn new_contiguous(vec: Vec<T>, shape: Vec<usize>) -> Self {
        debug_assert!(shape.len() >= 2);
        debug_assert_eq!(vec.len(), shape.iter().copied().product::<usize>());
        let strides = Self::row_major_strides(&shape);
        Self {
            data: Arc::new(vec),
            offset: 0,
            shape,
            strides,
        }
    }

    pub fn from_parts(
        data: Arc<Vec<T>>,
        offset: usize,
        shape: Vec<usize>,
        strides: Vec<isize>,
    ) -> Self {
        debug_assert_eq!(shape.len(), strides.len());
        Self {
            data,
            offset,
            shape,
            strides,
        }
    }

    #[inline]
    pub fn rank(&self) -> usize {
        self.shape.len()
    }

    #[inline]
    pub fn numel(&self) -> usize {
        self.shape.iter().copied().product()
    }

    /// True iff logical elements in row-major order form a contiguous `data[offset..offset + numel]` span.
    pub fn is_contiguous(&self) -> bool {
        let n = self.numel();
        if n <= 1 {
            return true;
        }
        let mut expected = 1isize;
        for (&dim, &st) in self.shape.iter().zip(&self.strides).rev() {
            if dim > 1 {
                if st != expected {
                    return false;
                }
                expected = expected.saturating_mul(dim as isize);
            }
        }
        true
    }

    #[inline]
    pub fn flat_index_0based(&self, coords0: &[usize]) -> usize {
        debug_assert_eq!(coords0.len(), self.shape.len());
        let mut pos = self.offset as isize;
        for (&c, &s) in coords0.iter().zip(&self.strides) {
            pos += (c as isize) * s;
        }
        pos as usize
    }

    #[inline]
    pub fn get_0based(&self, coords0: &[usize]) -> &T {
        &self.data[self.flat_index_0based(coords0)]
    }

    /// `O(1)` zero-copy transpose reversing all axes (`[M, N] -> [N, M]`).
    pub fn transpose(&self) -> Self {
        let mut shape = self.shape.clone();
        let mut strides = self.strides.clone();
        shape.reverse();
        strides.reverse();
        Self {
            data: Arc::clone(&self.data),
            offset: self.offset,
            shape,
            strides,
        }
    }

    /// `O(1)` zero-copy axis permutation using 0-based `axes`.
    pub fn permute_axes(&self, axes: &[usize]) -> Result<Self, EvalError> {
        let rank = self.rank();
        if axes.len() != rank {
            return Err(EvalError::DomainError(
                "permute_axes length must match tensor rank",
            ));
        }
        let mut seen = vec![false; rank];
        let mut new_shape = Vec::with_capacity(rank);
        let mut new_strides = Vec::with_capacity(rank);
        for &ax in axes {
            if ax >= rank || seen[ax] {
                return Err(EvalError::DomainError(
                    "permute_axes requires a valid permutation of axes",
                ));
            }
            seen[ax] = true;
            new_shape.push(self.shape[ax]);
            new_strides.push(self.strides[ax]);
        }
        Ok(Self {
            data: Arc::clone(&self.data),
            offset: self.offset,
            shape: new_shape,
            strides: new_strides,
        })
    }

    /// Iterates logical elements in canonical row-major order without intermediate allocations.
    pub fn for_each_logical<'a>(&'a self, mut f: impl FnMut(&'a T)) {
        let n = self.numel();
        if n == 0 {
            return;
        }
        if self.is_contiguous() {
            for item in &self.data[self.offset..self.offset + n] {
                f(item);
            }
            return;
        }
        let rank = self.shape.len();
        let mut coords = vec![0usize; rank];
        let mut pos = self.offset as isize;
        for _ in 0..n {
            f(&self.data[pos as usize]);
            for ax in (0..rank).rev() {
                coords[ax] += 1;
                pos += self.strides[ax];
                if coords[ax] < self.shape[ax] {
                    break;
                }
                pos -= (self.shape[ax] as isize) * self.strides[ax];
                coords[ax] = 0;
            }
        }
    }
}

impl<T: Clone> StridedBuf<T> {
    /// Materializes a compact row-major `Vec<T>` of length `numel()`.
    pub fn to_contiguous_vec(&self) -> Vec<T> {
        let n = self.numel();
        if self.is_contiguous() {
            return self.data[self.offset..self.offset + n].to_vec();
        }
        let mut out = Vec::with_capacity(n);
        self.for_each_logical(|v| out.push(v.clone()));
        out
    }

    /// Ensures `self` owns a compact, contiguous row-major `Vec<T>` (`offset == 0`) via CoW,
    /// returning a mutable slice over all `numel()` elements.
    pub fn make_mut_contiguous(&mut self) -> &mut [T] {
        let n = self.numel();
        if self.is_contiguous()
            && self.offset == 0
            && n == self.data.len()
            && Arc::strong_count(&self.data) == 1
        {
            &mut Arc::make_mut(&mut self.data)[..]
        } else {
            let compact = self.to_contiguous_vec();
            self.strides = Self::row_major_strides(&self.shape);
            self.offset = 0;
            self.data = Arc::new(compact);
            &mut Arc::make_mut(&mut self.data)[..]
        }
    }

    /// Updates a single scalar cell via compacting CoW.
    pub fn set_0based(&mut self, coords0: &[usize], val: T) {
        let _ = self.make_mut_contiguous();
        let idx = self.flat_index_0based(coords0);
        Arc::make_mut(&mut self.data)[idx] = val;
    }

    /// Reshapes to `new_shape` (`rank >= 2`): `O(1)` zero-copy when `is_contiguous()`,
    /// otherwise compacts logical elements first.
    pub fn reshape(&self, new_shape: Vec<usize>) -> Result<Self, EvalError> {
        if new_shape.len() < 2 {
            return Err(EvalError::DomainError(
                "StridedBuf::reshape requires rank >= 2; use DagArena::reshape for 1D targets",
            ));
        }
        let target_n = checked_shape_product(&new_shape)?;
        if target_n != self.numel() {
            return Err(EvalError::DomainError(
                "reshape element count does not match source length",
            ));
        }
        let new_strides = Self::row_major_strides(&new_shape);
        if self.is_contiguous() {
            Ok(Self {
                data: Arc::clone(&self.data),
                offset: self.offset,
                shape: new_shape,
                strides: new_strides,
            })
        } else {
            Ok(Self::new_contiguous(self.to_contiguous_vec(), new_shape))
        }
    }
}

// ============================================================================
// 3. Unified `ListBuffer` & `IndexSpec` (`SPEC.md` §4.1 & §4.2)
// ============================================================================

/// Copy-on-Write list & packed strided tensor backing representation (`SPEC.md` §4.1, Architecture §6.2).
#[derive(Clone, Debug)]
pub enum ListBuffer {
    DenseInt(SliceBuf<i64>),
    DenseFloat(SliceBuf<f64>),
    Generic(SliceBuf<Value>),
    RuleSet(SliceBuf<RuleId>, OnceLock<Arc<CompiledRuleSet>>),
    TensorInt(StridedBuf<i64>),
    TensorFloat(StridedBuf<f64>),
    TensorGeneric(StridedBuf<Value>),
}

impl ListBuffer {
    /// Logical outer length (`sb.len` for 1D lists; `tb.shape[0]` for N-D tensors).
    #[inline]
    pub fn len(&self) -> usize {
        match self {
            Self::DenseInt(sb) => sb.len,
            Self::DenseFloat(sb) => sb.len,
            Self::Generic(sb) => sb.len,
            Self::RuleSet(sb, _) => sb.len,
            Self::TensorInt(tb) => tb.shape[0],
            Self::TensorFloat(tb) => tb.shape[0],
            Self::TensorGeneric(tb) => tb.shape[0],
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline]
    pub fn is_tensor(&self) -> bool {
        matches!(
            self,
            Self::TensorInt(_) | Self::TensorFloat(_) | Self::TensorGeneric(_)
        )
    }

    /// Packed rank (`1` for 1D `SliceBuf` variants; `shape.len() >= 2` for `Tensor*`).
    #[inline]
    pub fn rank(&self) -> usize {
        match self {
            Self::DenseInt(_) | Self::DenseFloat(_) | Self::Generic(_) | Self::RuleSet(..) => 1,
            Self::TensorInt(tb) => tb.rank(),
            Self::TensorFloat(tb) => tb.rank(),
            Self::TensorGeneric(tb) => tb.rank(),
        }
    }

    /// Packed shape (`[len]` for 1D `SliceBuf` variants; `tb.shape` for `Tensor*`).
    pub fn shape(&self) -> Vec<usize> {
        match self {
            Self::DenseInt(sb) => vec![sb.len],
            Self::DenseFloat(sb) => vec![sb.len],
            Self::Generic(sb) => vec![sb.len],
            Self::RuleSet(sb, _) => vec![sb.len],
            Self::TensorInt(tb) => tb.shape.clone(),
            Self::TensorFloat(tb) => tb.shape.clone(),
            Self::TensorGeneric(tb) => tb.shape.clone(),
        }
    }

    #[inline]
    pub(crate) fn get_1d_0based_opt(&self, idx0: usize) -> Option<Value> {
        match self {
            Self::DenseInt(sb) => Some(Value::Int(sb.as_slice()[idx0])),
            Self::DenseFloat(sb) => Some(Value::float(sb.as_slice()[idx0])),
            Self::Generic(sb) => Some(sb.as_slice()[idx0]),
            Self::RuleSet(sb, _) => Some(Value::Rule(sb.as_slice()[idx0])),
            Self::TensorInt(_) | Self::TensorFloat(_) | Self::TensorGeneric(_) => None,
        }
    }

    #[inline]
    pub(crate) fn tensor_scalar_at_flat(&self, flat_idx: usize) -> Value {
        match self {
            Self::TensorInt(tb) => Value::Int(tb.data[flat_idx]),
            Self::TensorFloat(tb) => Value::float(tb.data[flat_idx]),
            Self::TensorGeneric(tb) => tb.data[flat_idx],
            _ => unreachable!("tensor_scalar_at_flat called on 1D ListBuffer"),
        }
    }

    /// 1-based element access on 1D `ListBuffer`s (`&self`).
    /// Note: For N-D `Tensor*` row view materialization, use `DagArena::index` or `DagArena::list_get_1based`.
    pub fn get_1based(&self, index: i64) -> Result<Value, EvalError> {
        let len = self.len();
        if index < 1 || (index as usize) > len {
            return Err(EvalError::OneBasedIndexOutOfBounds { index, len });
        }
        match self.get_1d_0based_opt((index as usize) - 1) {
            Some(v) => Ok(v),
            None => Err(EvalError::TypeError(
                "row slice of packed N-D tensor requires `DagArena::index` (`&mut DagArena`)",
            )),
        }
    }

    /// Returns 1D elements as `Vec<Value>` (panics if called directly on rank >= 2 `Tensor*`;
    /// use `DagArena::list_children_values` for uniform 1D + N-D child extraction).
    pub fn to_values(&self) -> Vec<Value> {
        match self {
            Self::DenseInt(sb) => sb.as_slice().iter().map(|&x| Value::Int(x)).collect(),
            Self::DenseFloat(sb) => sb.as_slice().iter().map(|&x| Value::float(x)).collect(),
            Self::Generic(sb) => sb.as_slice().to_vec(),
            Self::RuleSet(sb, _) => sb.as_slice().iter().map(|&id| Value::Rule(id)).collect(),
            Self::TensorInt(_) | Self::TensorFloat(_) | Self::TensorGeneric(_) => {
                panic!("ListBuffer::to_values called on rank >= 2 tensor; use DagArena::list_children_values")
            }
        }
    }

    /// Lazily compiles and caches the discrimination-tree `CompiledRuleSet` for `ListBuffer::RuleSet`.
    pub(crate) fn compiled_ruleset(
        &self,
        arena_rules: &[Arc< crate::CompiledRule >],
    ) -> Option<Arc<CompiledRuleSet>> {
        match self {
            Self::RuleSet(sb, lock) => Some(
                lock.get_or_init(|| {
                    Arc::new(CompiledRuleSet::from_rule_ids(
                        arena_rules,
                        sb.as_slice().to_vec(),
                    ))
                })
                .clone(),
            ),
            _ => None,
        }
    }
}

/// Per-axis concrete indexing/slicing descriptor for `DagArena::slice_nd` (`SPEC.md` §4.2).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IndexSpec {
    /// Single 1-based coordinate `i` (drops this axis from result rank).
    Index(i64),
    /// Inclusive 1-based range `start..end` (`step = 1`).
    Range { start: i64, end: i64 },
    /// Inclusive 1-based stepped range lowered from `range(start, stop, step: step)` in `[...]`.
    SteppedRange { start: i64, end: i64, step: i64 },
    /// Full axis `1..end`.
    All,
    /// Gather 1-based index list `[i_1, i_2, ...]`.
    Gather(Vec<i64>),
}

/// High-level evaluated argument inside `target[arg_1, arg_2, ...]` (`SPEC.md` §4.2, Architecture §7.2):
/// - Routes concrete `a..b` (`Range`) and `range(a, b, step: s)` (`SteppedRange`) directly to `O(1)`
///   zero-copy `SliceBuf` / `StridedBuf` views rather than `O(N)` `Gather` copies.
/// - Lifts symbolic targets or symbolic bounds (`xs[1..n]`, `A[1..n, j]`, `v[2..end-1]`) cleanly to
///   canonical `Index(...)` / `Range(...)` DAG nodes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IndexArg {
    /// Scalar 1-based integer index, 1D integer gather `List`, or symbolic index expression.
    Scalar(Value),
    /// Inclusive range `start..stop` (`a..b` inside `[...]`).
    Range { start: Value, stop: Value },
    /// Stepped range `range(start, stop, step: step)` inside `[...]`.
    SteppedRange {
        start: Value,
        stop: Value,
        step: Value,
    },
    /// Full axis (`1..end`).
    All,
}

// ============================================================================
// 4. Internal Packing, Optimistic Single-Pass Accumulator & Metadata Helpers
// ============================================================================

/// Maximum number of elements in one generated list, tensor or padded/joined string.
///
/// Checked before allocating: a failed or overcommitted allocation would abort or stall the process.
pub const MAX_LIST_LEN: usize = 100_000_000;

/// Rejects a requested element count above `MAX_LIST_LEN`.
#[inline]
pub(crate) fn check_list_len(n: usize) -> Result<usize, EvalError> {
    if n > MAX_LIST_LEN {
        return Err(EvalError::SizeLimitExceeded { max: MAX_LIST_LEN });
    }
    Ok(n)
}

/// Element count of a newly generated tensor of `shape`, limited to `MAX_LIST_LEN`.
fn generated_len(shape: &[usize]) -> Result<usize, EvalError> {
    if shape.contains(&0) {
        return Ok(0);
    }
    check_list_len(shape.iter().fold(1usize, |acc, &d| acc.saturating_mul(d)))
}

#[inline]
pub(crate) fn checked_shape_product(shape: &[usize]) -> Result<usize, EvalError> {
    shape
        .iter()
        .copied()
        .try_fold(1usize, usize::checked_mul)
        .ok_or(EvalError::IntegerOverflow)
}

///Logical node count of a rectangular tensor of `shape` whose scalar leaves each have size `1`:
/// `1 + d_0 + d_0*d_1 + ... + d_0*...*d_{k-1}` (matching nested `List` node count!).
#[inline]
pub(crate) fn scalar_tensor_tree_size(shape: &[usize]) -> u32 {
    let mut total = 1u32;
    let mut prod = 1u32;
    for &d in shape {
        prod = prod.saturating_mul(u32::try_from(d).unwrap_or(u32::MAX));
        total = total.saturating_add(prod);
    }
    total
}

/// Internal tier tag for rectangular packing in `make_list`.
#[derive(Copy, Clone, Eq, PartialEq)]
enum PackTier {
    Int,
    Float,
    Generic,
}

impl PackTier {
    #[inline]
    fn merge(self, other: Self) -> Self {
        if self == other {
            self
        } else {
            // Preserve strict `Int(0)` vs `Float(0.0)` separation by using `TensorGeneric` on mixed tiers!
            Self::Generic
        }
    }
}

/// Single-pass optimistic unboxed accumulator for `tabulate`, `map`, `map_elements`, `filter`, `scan`, etc.
enum ElementsAcc {
    Empty { cap: usize },
    Ints(Vec<i64>),
    Floats(Vec<f64>),
    Values(Vec<Value>),
}

impl ElementsAcc {
    #[inline]
    fn with_capacity(cap: usize) -> Self {
        Self::Empty { cap }
    }

    #[inline]
    fn len(&self) -> usize {
        match self {
            Self::Empty { .. } => 0,
            Self::Ints(vec) => vec.len(),
            Self::Floats(vec) => vec.len(),
            Self::Values(vec) => vec.len(),
        }
    }

    #[inline]
    fn push(&mut self, v: Value) {
        match self {
            Self::Empty { cap } => {
                let c = *cap;
                match v {
                    Value::Int(n) => {
                        let mut vec = Vec::with_capacity(c);
                        vec.push(n);
                        *self = Self::Ints(vec);
                    }
                    Value::Float(fl) => {
                        let mut vec = Vec::with_capacity(c);
                        vec.push(fl.get());
                        *self = Self::Floats(vec);
                    }
                    other => {
                        let mut vec = Vec::with_capacity(c);
                        vec.push(other);
                        *self = Self::Values(vec);
                    }
                }
            }
            Self::Ints(vec) => match v {
                Value::Int(n) => vec.push(n),
                other => {
                    let cap = vec.capacity().max(vec.len() + 1);
                    let mut vals = Vec::with_capacity(cap);
                    vals.extend(vec.iter().map(|&x| Value::Int(x)));
                    vals.push(other);
                    *self = Self::Values(vals);
                }
            },
            Self::Floats(vec) => match v {
                Value::Float(fl) => vec.push(fl.get()),
                other => {
                    let cap = vec.capacity().max(vec.len() + 1);
                    let mut vals = Vec::with_capacity(cap);
                    vals.extend(vec.iter().map(|&x| Value::float(x)));
                    vals.push(other);
                    *self = Self::Values(vals);
                }
            },
            Self::Values(vec) => vec.push(v),
        }
    }

    fn finish_1d(self, arena: &mut DagArena) -> Value {
        match self {
            Self::Empty { .. } => arena.make_list(Vec::new()),
            Self::Ints(vec) => arena.alloc_dense_int(SliceBuf::new(vec)),
            Self::Floats(vec) => arena.alloc_dense_float(SliceBuf::new(vec)),
            Self::Values(vals) => arena.make_list(vals),
        }
    }

    fn finish_nd(self, arena: &mut DagArena, shape: &[usize]) -> Result<Value, EvalError> {
        if shape.is_empty() {
            return Err(EvalError::DomainError("shape must have rank >= 1"));
        }
        if shape.len() == 1 {
            return Ok(self.finish_1d(arena));
        }
        if shape.contains(&0) {
            return arena.build_zero_dim_shape(shape);
        }
        match self {
            Self::Empty { .. } => arena.build_zero_dim_shape(shape),
            Self::Ints(vec) => {
                Ok(arena.alloc_tensor_int(StridedBuf::new_contiguous(vec, shape.to_vec())))
            }
            Self::Floats(vec) => {
                Ok(arena.alloc_tensor_float(StridedBuf::new_contiguous(vec, shape.to_vec())))
            }
            Self::Values(vals) => {
                if vals.iter().any(|v| matches!(v, Value::List(_) | Value::Rule(_))) {
                    // Cells returned nested lists or rules: group bottom-up via nested `make_list`.
                    let flat_1d = arena.alloc_generic_unpacked(SliceBuf::new(vals));
                    arena.reshape_nested_cells(flat_1d, shape)
                } else {
                    Ok(arena
                        .alloc_tensor_generic(StridedBuf::new_contiguous(vals, shape.to_vec())))
                }
            }
        }
    }
}

// ============================================================================
// 5. `DagArena` Stage 2.5 Implementation: Storage, Slicing, Tensors & Generators
// ============================================================================

impl DagArena {
    // --- Low-Level `ListEntry` Constructors ---

    #[inline]
    pub(crate) fn alloc_list_entry(&mut self, entry: ListEntry) -> Value {
        let id = ListId(self.lists.len() as u32);
        self.lists.push(entry);
        Value::List(id)
    }

    #[inline]
    pub(crate) fn alloc_dense_int(&mut self, sb: SliceBuf<i64>) -> Value {
        let size = 1u32.saturating_add(u32::try_from(sb.len).unwrap_or(u32::MAX));
        self.alloc_list_entry(ListEntry::eager(ListBuffer::DenseInt(sb), 1, size, 0))
    }

    #[inline]
    pub(crate) fn alloc_dense_float(&mut self, sb: SliceBuf<f64>) -> Value {
        let size = 1u32.saturating_add(u32::try_from(sb.len).unwrap_or(u32::MAX));
        self.alloc_list_entry(ListEntry::eager(ListBuffer::DenseFloat(sb), 1, size, 0))
    }

    #[inline]
    pub(crate) fn alloc_ruleset_slice(&mut self, sb: SliceBuf<RuleId>) -> Value {
        let size = 1u32.saturating_add(u32::try_from(sb.len).unwrap_or(u32::MAX));
        self.alloc_list_entry(ListEntry::eager(
            ListBuffer::RuleSet(sb, OnceLock::new()),
            1,
            size,
            0,
        ))
    }

    #[inline]
    pub(crate) fn alloc_tensor_int(&mut self, tb: StridedBuf<i64>) -> Value {
        let depth = u16::try_from(tb.rank()).unwrap_or(u16::MAX);
        let size = scalar_tensor_tree_size(&tb.shape);
        self.alloc_list_entry(ListEntry::eager(ListBuffer::TensorInt(tb), depth, size, 0))
    }

    #[inline]
    pub(crate) fn alloc_tensor_float(&mut self, tb: StridedBuf<f64>) -> Value {
        let depth = u16::try_from(tb.rank()).unwrap_or(u16::MAX);
        let size = scalar_tensor_tree_size(&tb.shape);
        self.alloc_list_entry(ListEntry::eager(
            ListBuffer::TensorFloat(tb),
            depth,
            size,
            0,
        ))
    }

    pub(crate) fn alloc_tensor_generic(&mut self, tb: StridedBuf<Value>) -> Value {
        let mut sym_bloom = 0u64;
        let mut max_leaf_depth = 0u16;
        let mut leaf_sizes = 0u32;
        tb.for_each_logical(|&v| {
            let (b, d, s) = self.value_metadata(v);
            sym_bloom |= b;
            max_leaf_depth = max_leaf_depth.max(d);
            leaf_sizes = leaf_sizes.saturating_add(s);
        });
        let rank_u16 = u16::try_from(tb.rank()).unwrap_or(u16::MAX);
        let depth = max_leaf_depth.saturating_add(rank_u16);
        let internal_headers =
            scalar_tensor_tree_size(&tb.shape[..tb.shape.len() - 1]);
        let size = internal_headers.saturating_add(leaf_sizes);
        self.alloc_list_entry(ListEntry::eager(
            ListBuffer::TensorGeneric(tb),
            depth,
            size,
            sym_bloom,
        ))
    }

    /// Allocates a 1D `ListBuffer::Generic` directly without rectangular re-packing
    /// (used when intentionally constructing ragged or raw 1D `Generic` containers).
    pub(crate) fn alloc_generic_unpacked(&mut self, sb: SliceBuf<Value>) -> Value {
        let mut sym_bloom = 0u64;
        let mut max_child_depth = 0u16;
        let mut size = 1u32;
        for &item in sb.as_slice() {
            let (b, d, s) = self.value_metadata(item);
            sym_bloom |= b;
            max_child_depth = max_child_depth.max(d);
            size = size.saturating_add(s);
        }
        self.alloc_list_entry(ListEntry::eager(
            ListBuffer::Generic(sb),
            max_child_depth.saturating_add(1),
            size,
            sym_bloom,
        ))
    }

    pub(crate) fn build_zero_dim_shape(&mut self, shape: &[usize]) -> Result<Value, EvalError> {
        if shape.is_empty() {
            return Err(EvalError::DomainError("shape must have rank >= 1"));
        }
        if shape[0] == 0 || shape.len() == 1 {
            return Ok(self.make_list(Vec::new()));
        }
        check_list_len(shape[0])?;
        let sub = self.build_zero_dim_shape(&shape[1..])?;
        Ok(self.alloc_generic_unpacked(SliceBuf::new(vec![sub; shape[0]])))
    }

    fn reshape_nested_cells(&mut self, flat_1d: Value, shape: &[usize]) -> Result<Value, EvalError> {
        let Value::List(lid) = flat_1d else {
            unreachable!()
        };
        let mut cur = self.list_buffer(lid).to_values();
        for &dim in shape[1..].iter().rev() {
            let mut next = Vec::with_capacity(cur.len() / dim);
            for chunk in cur.chunks(dim) {
                next.push(self.make_list(chunk.to_vec()));
            }
            cur = next;
        }
        Ok(self.make_list(cur))
    }

    /// Inspects whether `lid` is a non-empty rectangular numerical/symbolic array (not a `RuleSet` or ragged list).
    fn rectangular_child_info(&self, lid: ListId) -> Option<(PackTier, Vec<usize>)> {
        match self.list_buffer(lid) {
            ListBuffer::DenseInt(sb) if sb.len > 0 => Some((PackTier::Int, vec![sb.len])),
            ListBuffer::DenseFloat(sb) if sb.len > 0 => Some((PackTier::Float, vec![sb.len])),
            ListBuffer::TensorInt(tb) if !tb.shape.contains(&0) => {
                Some((PackTier::Int, tb.shape.clone()))
            }
            ListBuffer::TensorFloat(tb) if !tb.shape.contains(&0) => {
                Some((PackTier::Float, tb.shape.clone()))
            }
            ListBuffer::TensorGeneric(tb) if !tb.shape.contains(&0) => {
                Some((PackTier::Generic, tb.shape.clone()))
            }
            ListBuffer::Generic(sb) if sb.len > 0 => {
                // Since `make_list` packs rectangular nested lists bottom-up, a `Generic` list
                // that still contains any `Value::List` is either ragged or holds `RuleSet`/empty lists.
                let slice = sb.as_slice();
                if slice.iter().any(|v| matches!(v, Value::List(_) | Value::Rule(_))) {
                    None
                } else if slice.iter().all(|v| matches!(v, Value::Int(_))) {
                    Some((PackTier::Int, vec![sb.len]))
                } else if slice.iter().all(|v| matches!(v, Value::Float(_))) {
                    Some((PackTier::Float, vec![sb.len]))
                } else {
                    Some((PackTier::Generic, vec![sb.len]))
                }
            }
            _ => None,
        }
    }

    /// Attempts to pack a non-empty `items` slice of `Value::List`s of identical shape into a `Tensor*`.
    pub(crate) fn try_pack_rectangular_lists(&self, items: &[Value]) -> Option<ListBuffer> {
        if items.is_empty() {
            return None;
        }
        let Value::List(first_lid) = items[0] else {
            return None;
        };
        let (mut tier, sub_shape) = self.rectangular_child_info(first_lid)?;

        for &it in &items[1..] {
            let Value::List(cid) = it else {
                return None;
            };
            let (c_tier, c_shape) = self.rectangular_child_info(cid)?;
            if c_shape != sub_shape {
                return None;
            }
            tier = tier.merge(c_tier);
        }

        let mut full_shape = Vec::with_capacity(1 + sub_shape.len());
        full_shape.push(items.len());
        full_shape.extend_from_slice(&sub_shape);
        let child_numel: usize = sub_shape.iter().copied().product();
        let total = items.len().checked_mul(child_numel)?;

        match tier {
            PackTier::Int => {
                let mut flat = Vec::with_capacity(total);
                for &it in items {
                    let Value::List(cid) = it else { unreachable!() };
                    match self.list_buffer(cid) {
                        ListBuffer::DenseInt(sb) => flat.extend_from_slice(sb.as_slice()),
                        ListBuffer::TensorInt(tb) => tb.for_each_logical(|&x| flat.push(x)),
                        ListBuffer::Generic(sb) => {
                            flat.extend(sb.as_slice().iter().map(|v| match *v {
                                Value::Int(n) => n,
                                _ => unreachable!(),
                            }));
                        }
                        _ => unreachable!(),
                    }
                }
                Some(ListBuffer::TensorInt(StridedBuf::new_contiguous(
                    flat, full_shape,
                )))
            }
            PackTier::Float => {
                let mut flat = Vec::with_capacity(total);
                for &it in items {
                    let Value::List(cid) = it else { unreachable!() };
                    match self.list_buffer(cid) {
                        ListBuffer::DenseFloat(sb) => flat.extend_from_slice(sb.as_slice()),
                        ListBuffer::TensorFloat(tb) => tb.for_each_logical(|&x| flat.push(x)),
                        ListBuffer::Generic(sb) => {
                            flat.extend(sb.as_slice().iter().map(|v| match *v {
                                Value::Float(fl) => fl.get(),
                                _ => unreachable!(),
                            }));
                        }
                        _ => unreachable!(),
                    }
                }
                Some(ListBuffer::TensorFloat(StridedBuf::new_contiguous(
                    flat, full_shape,
                )))
            }
            PackTier::Generic => {
                let mut flat = Vec::with_capacity(total);
                for &it in items {
                    let Value::List(cid) = it else { unreachable!() };
                    match self.list_buffer(cid) {
                        ListBuffer::DenseInt(sb) => {
                            flat.extend(sb.as_slice().iter().map(|&x| Value::Int(x)));
                        }
                        ListBuffer::DenseFloat(sb) => {
                            flat.extend(sb.as_slice().iter().map(|&x| Value::float(x)));
                        }
                        ListBuffer::Generic(sb) => flat.extend_from_slice(sb.as_slice()),
                        ListBuffer::TensorInt(tb) => {
                            tb.for_each_logical(|&x| flat.push(Value::Int(x)));
                        }
                        ListBuffer::TensorFloat(tb) => {
                            tb.for_each_logical(|&x| flat.push(Value::float(x)));
                        }
                        ListBuffer::TensorGeneric(tb) => {
                            tb.for_each_logical(|&x| flat.push(x));
                        }
                        ListBuffer::RuleSet(..) => unreachable!(),
                    }
                }
                Some(ListBuffer::TensorGeneric(StridedBuf::new_contiguous(
                    flat, full_shape,
                )))
            }
        }
    }

    // --- Uniform `O(1)` Element / Row-View Extraction & Lazy `RuleSet` Access ---

    /// Returns the compiled discrimination-tree `CompiledRuleSet` if `id` is a `ListBuffer::RuleSet`.
    #[inline]
    pub fn list_ruleset(&self, id: ListId) -> Option<Arc<CompiledRuleSet>> {
        self.lists[id.0 as usize]
            .buffer
            .compiled_ruleset(&self.rules)
    }

    /// Extracts the 0-based `idx0`-th top-level element of `id`.
    /// - For 1D `SliceBuf` variants: returns the scalar/element `Value` directly in `O(1)`.
    /// - For rank-2 row-contiguous `Tensor*`: returns a zero-copy 1D `SliceBuf` `Value::List` in `O(1)`!
    /// - For rank-2 strided/transposed `Tensor*`: materializes the length-`N` row `SliceBuf`.
    /// - For rank `> 2` `Tensor*`: returns a zero-copy rank `K - 1` `StridedBuf` `Value::List` in `O(1)`!
    pub fn list_elem_0based(&mut self, id: ListId, idx0: usize) -> Value {
        if let Some(v) = self.lists[id.0 as usize].buffer.get_1d_0based_opt(idx0) {
            return v;
        }
        let parent_bloom = self.lists[id.0 as usize].sym_bloom;
        let buf = self.lists[id.0 as usize].buffer.clone();
        match buf {
            ListBuffer::TensorInt(tb) => {
                let row_off = (tb.offset as isize + (idx0 as isize) * tb.strides[0]) as usize;
                if tb.rank() == 2 {
                    let cols = tb.shape[1];
                    let sb = if cols <= 1 || tb.strides[1] == 1 {
                        SliceBuf::from_arc(tb.data, row_off, cols)
                    } else {
                        let mut v = Vec::with_capacity(cols);
                        let st = tb.strides[1];
                        for j in 0..cols {
                            v.push(tb.data[(row_off as isize + (j as isize) * st) as usize]);
                        }
                        SliceBuf::new(v)
                    };
                    self.alloc_dense_int(sb)
                } else {
                    let sub = StridedBuf::from_parts(
                        tb.data,
                        row_off,
                        tb.shape[1..].to_vec(),
                        tb.strides[1..].to_vec(),
                    );
                    self.alloc_tensor_int(sub)
                }
            }
            ListBuffer::TensorFloat(tb) => {
                let row_off = (tb.offset as isize + (idx0 as isize) * tb.strides[0]) as usize;
                if tb.rank() == 2 {
                    let cols = tb.shape[1];
                    let sb = if cols <= 1 || tb.strides[1] == 1 {
                        SliceBuf::from_arc(tb.data, row_off, cols)
                    } else {
                        let mut v = Vec::with_capacity(cols);
                        let st = tb.strides[1];
                        for j in 0..cols {
                            v.push(tb.data[(row_off as isize + (j as isize) * st) as usize]);
                        }
                        SliceBuf::new(v)
                    };
                    self.alloc_dense_float(sb)
                } else {
                    let sub = StridedBuf::from_parts(
                        tb.data,
                        row_off,
                        tb.shape[1..].to_vec(),
                        tb.strides[1..].to_vec(),
                    );
                    self.alloc_tensor_float(sub)
                }
            }
            ListBuffer::TensorGeneric(tb) => {
                let row_off = (tb.offset as isize + (idx0 as isize) * tb.strides[0]) as usize;
                if tb.rank() == 2 {
                    let cols = tb.shape[1];
                    if cols <= 1 || tb.strides[1] == 1 {
                        // Zero-copy 1D `Generic(SliceBuf<Value>)` view sharing `tb.data`!
                        let sb = SliceBuf::from_arc(tb.data, row_off, cols);
                        self.alloc_generic_slice_view(sb, parent_bloom)
                    } else {
                        let mut v = Vec::with_capacity(cols);
                        let st = tb.strides[1];
                        for j in 0..cols {
                            v.push(tb.data[(row_off as isize + (j as isize) * st) as usize]);
                        }
                        self.make_list(v)
                    }
                } else {
                    let sub = StridedBuf::from_parts(
                        tb.data,
                        row_off,
                        tb.shape[1..].to_vec(),
                        tb.strides[1..].to_vec(),
                    );
                    self.alloc_list_entry(ListEntry::lazy(
                        ListBuffer::TensorGeneric(sub),
                        parent_bloom,
                    ))
                }
            }
            _ => unreachable!(),
        }
    }

    #[inline]
    pub(crate) fn alloc_generic_slice_view(
        &mut self,
        sb: SliceBuf<Value>,
        conservative_bloom: u64,
    ) -> Value {
        if sb.is_empty() {
            return self.alloc_list_entry(ListEntry::eager(ListBuffer::Generic(sb), 1, 1, 0));
        }
        self.alloc_list_entry(ListEntry::lazy(ListBuffer::Generic(sb), conservative_bloom))
    }

    /// Packed form of a slice of a mixed or ragged list whose remaining elements form a matrix or a
    /// ruleset, so that it behaves like the same list written out. Stops at the first misfit.
    fn try_pack_slice(&self, items: &[Value]) -> Option<ListBuffer> {
        match items.first()? {
            Value::List(_) => self.try_pack_rectangular_lists(items),
            Value::Rule(_) => {
                let ids = items.iter().map(|v| match *v {
                    Value::Rule(rid) => Some(rid),
                    _ => None,
                });
                let ids = ids.collect::<Option<Vec<RuleId>>>()?;
                Some(ListBuffer::RuleSet(SliceBuf::new(ids), OnceLock::new()))
            }
            _ => None,
        }
    }

    /// 1-based top-level element access supporting both 1D lists and N-D tensors (`M[i]`).
    pub fn list_get_1based(&mut self, id: ListId, index: i64) -> Result<Value, EvalError> {
        let len = self.lists[id.0 as usize].buffer.len();
        if index < 1 || (index as usize) > len {
            return Err(EvalError::OneBasedIndexOutOfBounds { index, len });
        }
        Ok(self.list_elem_0based(id, (index as usize) - 1))
    }

    /// Materializes all top-level elements of `id` as `Vec<Value>` (creating zero-copy row views for `Tensor*`).
    pub fn list_children_values(&mut self, id: ListId) -> Vec<Value> {
        if !self.lists[id.0 as usize].buffer.is_tensor() {
            return self.lists[id.0 as usize].buffer.to_values();
        }
        let len = self.lists[id.0 as usize].buffer.len();
        let mut out = Vec::with_capacity(len);
        for idx0 in 0..len {
            out.push(self.list_elem_0based(id, idx0));
        }
        out
    }

    // --- `O(1)` Slicing, Gather Slicing & Multi-Dimensional Indexing (`SPEC.md` §4.2) ---

    /// Zero-copy `O(1)` 1-based inclusive slice `xs[start..end]` (`SPEC.md` §4.2, Architecture §6.1 & §7.2).
    /// Returns an empty list/view whenever `start > end` (e.g., `xs[2..end-1]` on length <= 2),
    /// while strictly enforcing `1 <= start` and `end <= len` when `start <= end`.
    pub fn list_slice_1based_zero_copy(
        &mut self,
        id: ListId,
        start: i64,
        end: i64,
    ) -> Result<Value, EvalError> {
        if start > end {
            if self.lists[id.0 as usize].buffer.is_tensor() {
                let mut empty_shape = self.lists[id.0 as usize].buffer.shape();
                empty_shape[0] = 0;
                return self.build_zero_dim_shape(&empty_shape);
            }
            return Ok(self.make_list(Vec::new()));
        }
        let len = self.lists[id.0 as usize].buffer.len();
        if start < 1 {
            return Err(EvalError::OneBasedIndexOutOfBounds { index: start, len });
        }
        if (end as usize) > len {
            return Err(EvalError::OneBasedIndexOutOfBounds { index: end, len });
        }
        let s0 = (start as usize) - 1;
        let sub_len = (end as usize) - s0;
        if s0 == 0 && sub_len == len {
            return Ok(Value::List(id));
        }

        let entry = &self.lists[id.0 as usize];
        let parent_bloom = entry.sym_bloom;
        let parent_eager_atoms =
            parent_bloom == 0 && entry.eager_depth().is_some_and(|d| d <= 1);

        match entry.buffer.clone() {
            ListBuffer::DenseInt(sb) => Ok(self.alloc_dense_int(sb.slice(s0, sub_len))),
            ListBuffer::DenseFloat(sb) => Ok(self.alloc_dense_float(sb.slice(s0, sub_len))),
            ListBuffer::RuleSet(sb, _) => Ok(self.alloc_ruleset_slice(sb.slice(s0, sub_len))),
            ListBuffer::Generic(sb) => {
                let sliced = sb.slice(s0, sub_len);
                if let Some(packed) = self.try_pack_slice(sliced.as_slice()) {
                    return Ok(self.alloc_list_entry(ListEntry::lazy(packed, parent_bloom)));
                }
                if parent_eager_atoms {
                    let sz = 1u32.saturating_add(u32::try_from(sub_len).unwrap_or(u32::MAX));
                    Ok(self.alloc_list_entry(ListEntry::eager(
                        ListBuffer::Generic(sliced),
                        1,
                        sz,
                        0,
                    )))
                } else {
                    Ok(self.alloc_generic_slice_view(sliced, parent_bloom))
                }
            }
            ListBuffer::TensorInt(tb) => {
                let new_off = (tb.offset as isize + (s0 as isize) * tb.strides[0]) as usize;
                let mut new_shape = tb.shape.clone();
                new_shape[0] = sub_len;
                let sub = StridedBuf::from_parts(tb.data, new_off, new_shape, tb.strides);
                Ok(self.alloc_tensor_int(sub))
            }
            ListBuffer::TensorFloat(tb) => {
                let new_off = (tb.offset as isize + (s0 as isize) * tb.strides[0]) as usize;
                let mut new_shape = tb.shape.clone();
                new_shape[0] = sub_len;
                let sub = StridedBuf::from_parts(tb.data, new_off, new_shape, tb.strides);
                Ok(self.alloc_tensor_float(sub))
            }
            ListBuffer::TensorGeneric(tb) => {
                let new_off = (tb.offset as isize + (s0 as isize) * tb.strides[0]) as usize;
                let mut new_shape = tb.shape.clone();
                new_shape[0] = sub_len;
                let sub = StridedBuf::from_parts(tb.data, new_off, new_shape, tb.strides);
                Ok(self.alloc_list_entry(ListEntry::lazy(
                    ListBuffer::TensorGeneric(sub),
                    parent_bloom,
                )))
            }
        }
    }

    /// Gather slice `xs[[i_1, i_2, ...]]` picking 1-based elements (`SPEC.md` §4.2).
    pub fn list_gather_1based(&mut self, id: ListId, idx_list: ListId) -> Result<Value, EvalError> {
        let indices = self.extract_1d_index_vec(idx_list)?;
        self.list_gather_indices(id, &indices)
    }

    /// 1-based character access `s[i]` returning a length-1 `Str` (`SPEC.md` §4.1 & §4.2).
    pub fn str_get_1based(&mut self, id: crate::StrId, index: i64) -> Result<Value, EvalError> {
        let len = self.str_char_len(id);
        if index < 1 || (index as usize) > len {
            return Err(EvalError::OneBasedIndexOutOfBounds { index, len });
        }
        Ok(self.intern_str_char_slice(id, (index as usize) - 1, 1))
    }

    /// Zero-copy `O(1)` 1-based inclusive character slice `s[start..end]` (`SPEC.md` §4.2):
    /// Returns `""` when `start > end`, and bounds-checks `1 <= start <= end <= len` otherwise.
    pub fn str_slice_1based_zero_copy(
        &mut self,
        id: crate::StrId,
        start: i64,
        end: i64,
    ) -> Result<Value, EvalError> {
        let len = self.str_char_len(id);
        let (s0, count) = resolve_1based_unit_range(start, end, len)?;
        Ok(self.intern_str_char_slice(id, s0, count))
    }

    /// Gather slice `s[[i_1, i_2, ...]]` picking 1-based Unicode scalar values (`SPEC.md` §4.2).
    pub fn str_gather_1based(
        &mut self,
        id: crate::StrId,
        idx_list: ListId,
    ) -> Result<Value, EvalError> {
        let indices = self.extract_1d_index_vec(idx_list)?;
        self.str_gather_indices(id, &indices)
    }

    fn str_gather_indices(
        &mut self,
        id: crate::StrId,
        indices: &[i64],
    ) -> Result<Value, EvalError> {
        let len = self.str_char_len(id);
        for &idx in indices {
            if idx < 1 || (idx as usize) > len {
                return Err(EvalError::OneBasedIndexOutOfBounds { index: idx, len });
            }
        }
        if indices.is_empty() {
            return Ok(self.intern_str(""));
        }
        if self.strings[id.0 as usize].is_ascii() {
            let bytes = self.strings[id.0 as usize].as_str().as_bytes();
            let mut out = Vec::with_capacity(indices.len());
            for &i in indices {
                out.push(bytes[(i as usize) - 1]);
            }
            let s = std::str::from_utf8(&out).expect("ASCII bytes are valid UTF-8");
            Ok(self.intern_str(s))
        } else {
            let mut out = String::with_capacity(indices.len() * 2);
            for &i in indices {
                let idx0 = (i as usize) - 1;
                let (b0, b1) = self.strings[id.0 as usize].char_byte_range_0based(idx0, idx0 + 1);
                out.push_str(&self.strings[id.0 as usize].as_str()[b0..b1]);
            }
            Ok(self.intern_str(&out))
        }
    }

    pub(crate) fn extract_1d_index_vec(&self, idx_list: ListId) -> Result<Vec<i64>, EvalError> {
        match self.list_buffer(idx_list) {
            ListBuffer::DenseInt(sb) => Ok(sb.as_slice().to_vec()),
            ListBuffer::Generic(sb) if sb.is_empty() => Ok(Vec::new()),
            ListBuffer::Generic(sb) => {
                let mut out = Vec::with_capacity(sb.len);
                for &v in sb.as_slice() {
                    match v {
                        Value::Int(n) => out.push(n),
                        Value::BigInt(bid) => {
                            let clamped = if self.bigint_val(bid).is_negative() {
                                i64::MIN
                            } else {
                                i64::MAX
                            };
                            out.push(clamped);
                        }
                        _ => {
                            return Err(EvalError::TypeError(
                                "gather index list must be a 1D list of integers",
                            ));
                        }
                    }
                }
                Ok(out)
            }
            _ => Err(EvalError::TypeError(
                "gather index list must be a 1D list of integers",
            )),
        }
    }

    fn list_gather_indices(&mut self, id: ListId, indices: &[i64]) -> Result<Value, EvalError> {
        let len = self.lists[id.0 as usize].buffer.len();
        for &idx in indices {
            if idx < 1 || (idx as usize) > len {
                return Err(EvalError::OneBasedIndexOutOfBounds { index: idx, len });
            }
        }
        if indices.is_empty() {
            return Ok(self.make_list(Vec::new()));
        }
        match self.lists[id.0 as usize].buffer.clone() {
            ListBuffer::DenseInt(sb) => {
                let src = sb.as_slice();
                let gathered: Vec<i64> = indices.iter().map(|&i| src[(i as usize) - 1]).collect();
                Ok(self.alloc_dense_int(SliceBuf::new(gathered)))
            }
            ListBuffer::DenseFloat(sb) => {
                let src = sb.as_slice();
                let gathered: Vec<f64> = indices.iter().map(|&i| src[(i as usize) - 1]).collect();
                Ok(self.alloc_dense_float(SliceBuf::new(gathered)))
            }
            ListBuffer::RuleSet(sb, _) => {
                let src = sb.as_slice();
                let gathered: Vec<RuleId> =
                    indices.iter().map(|&i| src[(i as usize) - 1]).collect();
                Ok(self.alloc_ruleset_slice(SliceBuf::new(gathered)))
            }
            _ => {
                let mut vals = Vec::with_capacity(indices.len());
                for &i in indices {
                    vals.push(self.list_elem_0based(id, (i as usize) - 1));
                }
                Ok(self.make_list(vals))
            }
        }
    }

    /// Multi-dimensional / deep indexing `M[i, j, ...]` (`SPEC.md` §4.2, Architecture §6.2):
    /// - Packed `Tensor*` + concrete integer coordinates: computes strided offset in `O(1)`.
    /// - Ragged `Generic` nested lists: chains 1-based indexing sequentially (`M[i][j]...`).
    /// - Symbolic target or any symbolic index (`A[i, j]`, `M[i, 2]`): lifts to `Expr(Index(target, i, j, ...))`.
    pub fn index_multi(&mut self, target: Value, indices: &[Value]) -> Result<Value, EvalError> {
        if indices.is_empty() {
            return Err(EvalError::ArityError {
                head: "Index",
                expected: 2,
                found: 1,
            });
        }
        if indices.len() == 1 {
            return self.index(target, indices[0]);
        }
        if matches!(target, Value::Str(_)) {
            return Err(EvalError::TypeError(
                "cannot index 1D `Str` with multiple axes",
            ));
        }

        // Validate index types upfront and detect whether any index is symbolic (`Sym` / `Expr`).
        let mut has_symbolic_idx = false;
        for &idx in indices {
            match idx {
                Value::Int(_) | Value::BigInt(_) | Value::List(_) => {}
                Value::Sym(_) | Value::Expr(_) => has_symbolic_idx = true,
                Value::Float(_)
                | Value::BigFloat(_)
                | Value::Rational(_)
                | Value::Bool(_)
                | Value::Str(_)
                | Value::Rule(_)
                | Value::Builtin(_) => {
                    return Err(EvalError::TypeError(
                        "index must be an integer, integer gather list, or symbolic expression",
                    ));
                }
            }
        }

        if matches!(target, Value::Sym(_) | Value::Expr(_)) || has_symbolic_idx {
            if !matches!(target, Value::Sym(_) | Value::Expr(_) | Value::List(_)) {
                return Err(EvalError::TypeError("value is not indexable"));
            }
            let mut raw_args = Vec::with_capacity(1 + indices.len());
            raw_args.push(target);
            raw_args.extend_from_slice(indices);
            return self.intern_raw(HeadId::INDEX, raw_args).map(Value::Expr);
        }

        let Value::List(lid) = target else {
            return Err(EvalError::TypeError("value is not indexable"));
        };

        // Fast `O(1)` strided lookup when `target` is a packed `Tensor*` and indices are concrete `Int`s!
        if self.lists[lid.0 as usize].buffer.is_tensor()
            && indices.iter().all(|v| matches!(v, Value::Int(_)))
        {
            let rank = self.lists[lid.0 as usize].buffer.rank();
            let prefix_k = indices.len().min(rank);
            let mut coords0 = Vec::with_capacity(prefix_k);
            {
                let shape = self.lists[lid.0 as usize].buffer.shape();
                for (ax, &iv) in indices[..prefix_k].iter().enumerate() {
                    let Value::Int(idx) = iv else { unreachable!() };
                    let dim = shape[ax];
                    if idx < 1 || (idx as usize) > dim {
                        return Err(EvalError::OneBasedIndexOutOfBounds {
                            index: idx,
                            len: dim,
                        });
                    }
                    coords0.push((idx as usize) - 1);
                }
            }

            if indices.len() == rank {
                let buf = &self.lists[lid.0 as usize].buffer;
                let flat_idx = match buf {
                    ListBuffer::TensorInt(tb) => tb.flat_index_0based(&coords0),
                    ListBuffer::TensorFloat(tb) => tb.flat_index_0based(&coords0),
                    ListBuffer::TensorGeneric(tb) => tb.flat_index_0based(&coords0),
                    _ => unreachable!(),
                };
                return Ok(buf.tensor_scalar_at_flat(flat_idx));
            } else if indices.len() < rank {
                let specs: Vec<IndexSpec> = indices
                    .iter()
                    .map(|v| match *v {
                        Value::Int(i) => IndexSpec::Index(i),
                        _ => unreachable!(),
                    })
                    .collect();
                return self.slice_nd(target, &specs);
            } else {
                // `indices.len() > rank`: resolve scalar at `coords0`, then chain remaining indices.
                let buf = &self.lists[lid.0 as usize].buffer;
                let flat_idx = match buf {
                    ListBuffer::TensorInt(tb) => tb.flat_index_0based(&coords0),
                    ListBuffer::TensorFloat(tb) => tb.flat_index_0based(&coords0),
                    ListBuffer::TensorGeneric(tb) => tb.flat_index_0based(&coords0),
                    _ => unreachable!(),
                };
                let mut cur = buf.tensor_scalar_at_flat(flat_idx);
                for &rem_idx in &indices[rank..] {
                    cur = self.index(cur, rem_idx)?;
                }
                return Ok(cur);
            }
        }

        // If any index is `Gather` (`Value::List`) on multi-axis indexing, route through `slice_nd`.
        if indices.iter().any(|v| matches!(v, Value::List(_))) {
            let mut specs = Vec::with_capacity(indices.len());
            for &iv in indices {
                match iv {
                    Value::Int(i) => specs.push(IndexSpec::Index(i)),
                    Value::BigInt(bid) => {
                        let clamped = if self.bigint_val(bid).is_negative() {
                            i64::MIN
                        } else {
                            i64::MAX
                        };
                        specs.push(IndexSpec::Index(clamped));
                    }
                    Value::List(glid) => {
                        specs.push(IndexSpec::Gather(self.extract_1d_index_vec(glid)?));
                    }
                    _ => unreachable!(),
                }
            }
            return self.slice_nd(target, &specs);
        }

        // Ragged `Generic` / general sequential 1-based indexing (`M[i][j]...`).
        let mut cur = target;
        for &iv in indices {
            cur = self.index(cur, iv)?;
        }
        Ok(cur)
    }

    /// N-dimensional strided sub-view slicing `M[spec_1, spec_2, ...]` (`SPEC.md` §4.2, Architecture §6.2).
    pub fn slice_nd(&mut self, target: Value, specs: &[IndexSpec]) -> Result<Value, EvalError> {
        if specs.is_empty() {
            return Ok(target);
        }
        if let Value::Str(sid) = target {
            if specs.len() > 1 {
                return Err(EvalError::TypeError(
                    "cannot index 1D `Str` with multiple axes",
                ));
            }
            return match &specs[0] {
                IndexSpec::Index(idx) => self.str_get_1based(sid, *idx),
                IndexSpec::All => Ok(target),
                IndexSpec::Range { start, end } => {
                    self.str_slice_1based_zero_copy(sid, *start, *end)
                }
                IndexSpec::SteppedRange { start, end, step } => {
                    let len = self.str_char_len(sid);
                    let (s0, count) = resolve_1based_stepped_range(*start, *end, *step, len)?;
                    let mut indices = Vec::with_capacity(count);
                    for k in 0..count {
                        indices.push(((s0 as i64) + 1) + (k as i64) * (*step));
                    }
                    self.str_gather_indices(sid, &indices)
                }
                IndexSpec::Gather(indices) => self.str_gather_indices(sid, indices),
            };
        }
        let Value::List(lid) = target else {
            return Err(EvalError::TypeError("slice_nd requires a List or Str target"));
        };

        // `O(1)` strided view path on packed `Tensor*` when no `Gather` spec is used and `specs.len() <= rank`:
        let is_tensor = self.lists[lid.0 as usize].buffer.is_tensor();
        let rank = self.lists[lid.0 as usize].buffer.rank();
        let has_gather = specs.iter().any(|s| matches!(s, IndexSpec::Gather(_)));

        if is_tensor && !has_gather && specs.len() <= rank {
            let parent_bloom = self.lists[lid.0 as usize].sym_bloom;
            let (orig_shape, orig_strides, orig_offset) = match &self.lists[lid.0 as usize].buffer {
                ListBuffer::TensorInt(tb) => (tb.shape.clone(), tb.strides.clone(), tb.offset),
                ListBuffer::TensorFloat(tb) => (tb.shape.clone(), tb.strides.clone(), tb.offset),
                ListBuffer::TensorGeneric(tb) => (tb.shape.clone(), tb.strides.clone(), tb.offset),
                _ => unreachable!(),
            };

            let mut new_offset = orig_offset as isize;
            let mut new_shape = Vec::new();
            let mut new_strides = Vec::new();

            for (ax, spec) in specs.iter().enumerate() {
                let dim = orig_shape[ax];
                let st = orig_strides[ax];
                match *spec {
                    IndexSpec::Index(idx) => {
                        if idx < 1 || (idx as usize) > dim {
                            return Err(EvalError::OneBasedIndexOutOfBounds {
                                index: idx,
                                len: dim,
                            });
                        }
                        new_offset += ((idx - 1) as isize) * st;
                    }
                    IndexSpec::All => {
                        new_shape.push(dim);
                        new_strides.push(st);
                    }
                    IndexSpec::Range { start, end } => {
                        let (s0, count) = resolve_1based_unit_range(start, end, dim)?;
                        new_offset += (s0 as isize) * st;
                        new_shape.push(count);
                        new_strides.push(st);
                    }
                    IndexSpec::SteppedRange { start, end, step } => {
                        let (s0, count) = resolve_1based_stepped_range(start, end, step, dim)?;
                        new_offset += (s0 as isize) * st;
                        new_shape.push(count);
                        new_strides.push(st * (step as isize));
                    }
                    IndexSpec::Gather(_) => unreachable!(),
                }
            }

            // Preserve any trailing unindexed dimensions `specs.len()..rank`:
            for ax in specs.len()..rank {
                new_shape.push(orig_shape[ax]);
                new_strides.push(orig_strides[ax]);
            }

            if new_shape.is_empty() {
                // All dimensions indexed by `IndexSpec::Index`: scalar!
                return Ok(self.lists[lid.0 as usize]
                    .buffer
                    .tensor_scalar_at_flat(new_offset as usize));
            }
            if new_shape.contains(&0) {
                return self.build_zero_dim_shape(&new_shape);
            }

            let buf_clone = self.lists[lid.0 as usize].buffer.clone();
            if new_shape.len() == 1 {
                let n = new_shape[0];
                let st0 = new_strides[0];
                let off_u = new_offset as usize;
                return match buf_clone {
                    ListBuffer::TensorInt(tb) => {
                        let sb = if n <= 1 || st0 == 1 {
                            SliceBuf::from_arc(tb.data, off_u, n)
                        } else {
                            let mut v = Vec::with_capacity(n);
                            for k in 0..n {
                                v.push(tb.data[(new_offset + (k as isize) * st0) as usize]);
                            }
                            SliceBuf::new(v)
                        };
                        Ok(self.alloc_dense_int(sb))
                    }
                    ListBuffer::TensorFloat(tb) => {
                        let sb = if n <= 1 || st0 == 1 {
                            SliceBuf::from_arc(tb.data, off_u, n)
                        } else {
                            let mut v = Vec::with_capacity(n);
                            for k in 0..n {
                                v.push(tb.data[(new_offset + (k as isize) * st0) as usize]);
                            }
                            SliceBuf::new(v)
                        };
                        Ok(self.alloc_dense_float(sb))
                    }
                    ListBuffer::TensorGeneric(tb) => {
                        if n <= 1 || st0 == 1 {
                            let sb = SliceBuf::from_arc(tb.data, off_u, n);
                            Ok(self.alloc_generic_slice_view(sb, parent_bloom))
                        } else {
                            let mut v = Vec::with_capacity(n);
                            for k in 0..n {
                                v.push(tb.data[(new_offset + (k as isize) * st0) as usize]);
                            }
                            Ok(self.make_list(v))
                        }
                    }
                    _ => unreachable!(),
                };
            }

            let off_u = new_offset as usize;
            return match buf_clone {
                ListBuffer::TensorInt(tb) => Ok(self.alloc_tensor_int(StridedBuf::from_parts(
                    tb.data,
                    off_u,
                    new_shape,
                    new_strides,
                ))),
                ListBuffer::TensorFloat(tb) => {
                    Ok(self.alloc_tensor_float(StridedBuf::from_parts(
                        tb.data,
                        off_u,
                        new_shape,
                        new_strides,
                    )))
                }
                ListBuffer::TensorGeneric(tb) => Ok(self.alloc_list_entry(ListEntry::lazy(
                    ListBuffer::TensorGeneric(StridedBuf::from_parts(
                        tb.data,
                        off_u,
                        new_shape,
                        new_strides,
                    )),
                    parent_bloom,
                ))),
                _ => unreachable!(),
            };
        }

        // General recursive slicing across 1D lists, `Gather`, or ragged nested `Generic` lists:
        let first_spec = &specs[0];
        let rest_specs = &specs[1..];
        let axis_sliced = match first_spec {
            IndexSpec::Index(idx) => {
                let elem = self.list_get_1based(lid, *idx)?;
                return if rest_specs.is_empty() {
                    Ok(elem)
                } else {
                    self.slice_nd(elem, rest_specs)
                };
            }
            IndexSpec::All => target,
            IndexSpec::Range { start, end } => {
                self.list_slice_1based_zero_copy(lid, *start, *end)?
            }
            IndexSpec::SteppedRange { start, end, step } => {
                let len = self.lists[lid.0 as usize].buffer.len();
                let (s0, count) = resolve_1based_stepped_range(*start, *end, *step, len)?;
                let mut indices = Vec::with_capacity(count);
                for k in 0..count {
                    indices.push(((s0 as i64) + 1) + (k as i64) * (*step));
                }
                self.list_gather_indices(lid, &indices)?
            }
            IndexSpec::Gather(indices) => self.list_gather_indices(lid, indices)?,
        };

        if rest_specs.is_empty() {
            return Ok(axis_sliced);
        }

        let Value::List(sub_lid) = axis_sliced else {
            return Err(EvalError::TypeError("slice_nd expected nested List"));
        };
        let children = self.list_children_values(sub_lid);
        let mut out_rows = Vec::with_capacity(children.len());
        for child in children {
            out_rows.push(self.slice_nd(child, rest_specs)?);
        }
        Ok(self.make_list(out_rows))
    }

    /// Evaluates 1-based indexing/slicing `target[arg_1, arg_2, ...]` over `IndexArg` descriptors (`SPEC.md` §4.2):
    /// - Concrete 1D `xs[a..b]` -> `list_slice_1based_zero_copy` (`O(1)` zero-copy `SliceBuf` view).
    /// - Concrete N-D `M[r1..r2, c1..c2]` or `SteppedRange` -> `slice_nd` (`O(1)` zero-copy `StridedBuf` view).
    /// - Symbolic `target` or any symbolic index/range bound (`xs[1..n]`, `A[1..n, j]`) -> lifts to `Index(...)`.
    pub fn index_args(&mut self, target: Value, args: &[IndexArg]) -> Result<Value, EvalError> {
        if args.is_empty() {
            return Err(EvalError::ArityError {
                head: "Index",
                expected: 2,
                found: 1,
            });
        }

        let validate_int_or_sym_bound = |arena: &DagArena, v: Value| -> Result<Option<i64>, EvalError> {
            match v {
                Value::Int(i) => Ok(Some(i)),
                Value::BigInt(bid) => {
                    let clamped = if arena.bigint_val(bid).is_negative() {
                        i64::MIN
                    } else {
                        i64::MAX
                    };
                    Ok(Some(clamped))
                }
                Value::Sym(_) | Value::Expr(_) => Ok(None),
                _ => Err(EvalError::TypeError(
                    "slice range bounds must be integers or symbolic expressions",
                )),
            }
        };

        // Check argument validity and detect whether any bound or index is symbolic.
        let mut any_symbolic_arg = false;
        for arg in args {
            match *arg {
                IndexArg::Scalar(v) => match v {
                    Value::Int(_) | Value::BigInt(_) | Value::List(_) => {}
                    Value::Sym(_) | Value::Expr(_) => any_symbolic_arg = true,
                    _ => {
                        return Err(EvalError::TypeError(
                            "index must be an integer, integer gather list, or symbolic expression",
                        ));
                    }
                },
                IndexArg::Range { start, stop } => {
                    if validate_int_or_sym_bound(self, start)?.is_none()
                        || validate_int_or_sym_bound(self, stop)?.is_none()
                    {
                        any_symbolic_arg = true;
                    }
                }
                IndexArg::SteppedRange { start, stop, step } => {
                    let s_opt = validate_int_or_sym_bound(self, step)?;
                    if s_opt == Some(0) {
                        return Err(EvalError::DomainError("slice step cannot be zero"));
                    }
                    if validate_int_or_sym_bound(self, start)?.is_none()
                        || validate_int_or_sym_bound(self, stop)?.is_none()
                        || s_opt.is_none()
                    {
                        any_symbolic_arg = true;
                    }
                }
                IndexArg::All => {}
            }
        }

        // Lift symbolic target or symbolic index/range bounds to `Expr(Index(target, ...))`:
        if matches!(target, Value::Str(_)) && args.len() > 1 {
            return Err(EvalError::TypeError(
                "cannot index 1D `Str` with multiple axes",
            ));
        }
        if matches!(target, Value::Sym(_) | Value::Expr(_)) || any_symbolic_arg {
            if !matches!(
                target,
                Value::Sym(_) | Value::Expr(_) | Value::List(_) | Value::Str(_)
            ) {
                return Err(EvalError::TypeError("value is not indexable"));
            }
            let mut raw_args = Vec::with_capacity(1 + args.len());
            raw_args.push(target);
            for (ax, arg) in args.iter().enumerate() {
                let lowered = match *arg {
                    IndexArg::Scalar(v) => v,
                    IndexArg::Range { start, stop } => self
                        .intern_raw(HeadId::RANGE, vec![start, stop])
                        .map(Value::Expr)?,
                    IndexArg::SteppedRange { start, stop, step } => self
                        .intern_raw(HeadId::RANGE, vec![start, stop, step])
                        .map(Value::Expr)?,
                    IndexArg::All => {
                        let end_v = match target {
                            Value::List(lid) if ax < self.lists[lid.0 as usize].buffer.rank() => {
                                Value::Int(self.lists[lid.0 as usize].buffer.shape()[ax] as i64)
                            }
                            Value::Str(sid) if ax == 0 => Value::Int(self.str_char_len(sid) as i64),
                            _ => self.end_sentinel(),
                        };
                        self.intern_raw(HeadId::RANGE, vec![Value::Int(1), end_v])
                            .map(Value::Expr)?
                    }
                };
                raw_args.push(lowered);
            }
            return self.intern_raw(HeadId::INDEX, raw_args).map(Value::Expr);
        }

        if let Value::Str(sid) = target {
            return match args[0] {
                IndexArg::Scalar(v) => self.index(target, v),
                IndexArg::Range { start, stop } => {
                    let a = validate_int_or_sym_bound(self, start)?.unwrap();
                    let b = validate_int_or_sym_bound(self, stop)?.unwrap();
                    self.str_slice_1based_zero_copy(sid, a, b)
                }
                IndexArg::All => Ok(target),
                IndexArg::SteppedRange { start, stop, step } => {
                    let a = validate_int_or_sym_bound(self, start)?.unwrap();
                    let b = validate_int_or_sym_bound(self, stop)?.unwrap();
                    let s = validate_int_or_sym_bound(self, step)?.unwrap();
                    self.slice_nd(
                        target,
                        &[IndexSpec::SteppedRange {
                            start: a,
                            end: b,
                            step: s,
                        }],
                    )
                }
            };
        }

        let Value::List(lid) = target else {
            return Err(EvalError::TypeError("value is not indexable"));
        };

        // Fast 1D single-argument paths:
        if args.len() == 1 {
            match args[0] {
                IndexArg::Scalar(v) => return self.index(target, v),
                IndexArg::Range { start, stop } => {
                    let a = validate_int_or_sym_bound(self, start)?.unwrap();
                    let b = validate_int_or_sym_bound(self, stop)?.unwrap();
                    return self.list_slice_1based_zero_copy(lid, a, b);
                }
                IndexArg::All => return Ok(target),
                IndexArg::SteppedRange { .. } => {}
            }
        }

        // Fast pure-scalar path (`M[i, j, ...]`):
        if args.iter().all(|a| matches!(a, IndexArg::Scalar(_))) {
            let scalars: Vec<Value> = args
                .iter()
                .map(|a| match *a {
                    IndexArg::Scalar(v) => v,
                    _ => unreachable!(),
                })
                .collect();
            return self.index_multi(target, &scalars);
        }

        // Convert concrete `IndexArg`s into `IndexSpec`s and dispatch to `slice_nd`:
        let mut specs = Vec::with_capacity(args.len());
        for arg in args {
            match *arg {
                IndexArg::Scalar(Value::List(glid)) => {
                    specs.push(IndexSpec::Gather(self.extract_1d_index_vec(glid)?));
                }
                IndexArg::Scalar(v) => {
                    specs.push(IndexSpec::Index(
                        validate_int_or_sym_bound(self, v)?.unwrap(),
                    ));
                }
                IndexArg::Range { start, stop } => {
                    specs.push(IndexSpec::Range {
                        start: validate_int_or_sym_bound(self, start)?.unwrap(),
                        end: validate_int_or_sym_bound(self, stop)?.unwrap(),
                    });
                }
                IndexArg::SteppedRange { start, stop, step } => {
                    specs.push(IndexSpec::SteppedRange {
                        start: validate_int_or_sym_bound(self, start)?.unwrap(),
                        end: validate_int_or_sym_bound(self, stop)?.unwrap(),
                        step: validate_int_or_sym_bound(self, step)?.unwrap(),
                    });
                }
                IndexArg::All => specs.push(IndexSpec::All),
            }
        }
        self.slice_nd(target, &specs)
    }

    /// Evaluates `target[expr_1, ..., expr_arity]` binding contextual `end` per axis (`SPEC.md` §4.2):
    /// - For packed `Tensor*`, passes `Value::Int(shape[ax] as i64)` to `eval_axis(arena, ax, end_val)`.
    /// - For ragged nested `Generic` lists, resolves `end` dynamically against each selected container's length.
    /// - For symbolic `target`, passes `arena.end_sentinel()` (`HeadId::END`) so `v[2..end-1]` lifts cleanly.
    pub fn index_with_end<F>(
        &mut self,
        target: Value,
        arity: usize,
        mut eval_axis: F,
    ) -> Result<Value, EvalError>
    where
        F: FnMut(&mut DagArena, usize, Value) -> Result<IndexArg, EvalError>,
    {
        self.index_with_end_from(target, 0, arity, &mut eval_axis)
    }

    fn index_with_end_from<F>(
        &mut self,
        target: Value,
        base_axis: usize,
        rem_arity: usize,
        eval_axis: &mut F,
    ) -> Result<Value, EvalError>
    where
        F: FnMut(&mut DagArena, usize, Value) -> Result<IndexArg, EvalError>,
    {
        if rem_arity == 0 {
            return Err(EvalError::ArityError {
                head: "Index",
                expected: 2,
                found: 1,
            });
        }

        match target {
            Value::Sym(_) | Value::Expr(_) => {
                let end_tok = self.end_sentinel();
                let mut evaluated = Vec::with_capacity(rem_arity);
                for k in 0..rem_arity {
                    evaluated.push(eval_axis(self, base_axis + k, end_tok)?);
                }
                self.index_args(target, &evaluated)
            }
            Value::List(lid) => {
                let is_tensor = self.lists[lid.0 as usize].buffer.is_tensor();
                let rank = self.lists[lid.0 as usize].buffer.rank();

                if rem_arity == 1 || (is_tensor && rem_arity <= rank) {
                    let shape = self.lists[lid.0 as usize].buffer.shape();
                    let mut evaluated = Vec::with_capacity(rem_arity);
                    for (k, &dim) in shape.iter().enumerate().take(rem_arity) {
                        let end_val = Value::Int(dim as i64);
                        evaluated.push(eval_axis(self, base_axis + k, end_val)?);
                    }
                    return self.index_args(target, &evaluated);
                }

                // Multi-axis indexing across ragged `Generic` lists (or `rem_arity > rank` tensors):
                let len0 = self.lists[lid.0 as usize].buffer.len();
                let arg0 = eval_axis(self, base_axis, Value::Int(len0 as i64))?;
                let drops_axis0 = matches!(
                    arg0,
                    IndexArg::Scalar(v) if !matches!(v, Value::List(_) | Value::Sym(_) | Value::Expr(_))
                );
                let step0 = self.index_args(target, std::slice::from_ref(&arg0))?;

                if matches!(step0, Value::Sym(_) | Value::Expr(_)) {
                    let end_tok = self.end_sentinel();
                    let mut full_args = Vec::with_capacity(rem_arity);
                    full_args.push(arg0);
                    for k in 1..rem_arity {
                        full_args.push(eval_axis(self, base_axis + k, end_tok)?);
                    }
                    return self.index_args(target, &full_args);
                }

                if drops_axis0 {
                    self.index_with_end_from(step0, base_axis + 1, rem_arity - 1, eval_axis)
                } else {
                    let Value::List(sub_lid) = step0 else {
                        return Err(EvalError::TypeError("slice expected nested List"));
                    };
                    let children = self.list_children_values(sub_lid);
                    let mut out_rows = Vec::with_capacity(children.len());
                    for child in children {
                        out_rows.push(self.index_with_end_from(
                            child,
                            base_axis + 1,
                            rem_arity - 1,
                            eval_axis,
                        )?);
                    }
                    Ok(self.make_list(out_rows))
                }
            }
            Value::Str(sid) => {
                if rem_arity > 1 {
                    return Err(EvalError::TypeError(
                        "cannot index 1D `Str` with multiple axes",
                    ));
                }
                let end_val = Value::Int(self.str_char_len(sid) as i64);
                let arg0 = eval_axis(self, base_axis, end_val)?;
                self.index_args(target, std::slice::from_ref(&arg0))
            }
            _ => Err(EvalError::TypeError("value is not indexable")),
        }
    }

    // --- Functional Structural Updates (`part`, `set_part`, `update_part`) & AST Inspection ---

    /// Uniform 1-based structural traversal across `List`, packed `Tensor*`, `Str`, and `Expr` (`SPEC.md` §4.2).
    pub fn part(&mut self, val: Value, path: &[i64]) -> Result<Value, EvalError> {
        let mut cur = val;
        let mut idx = 0usize;
        while idx < path.len() {
            match cur {
                Value::Expr(eid) => {
                    cur = self.expr_arg_1based(eid, path[idx])?;
                    idx += 1;
                }
                Value::Str(sid) => {
                    if idx + 1 < path.len() {
                        return Err(EvalError::TypeError(
                            "cannot traverse deeper than character level inside `Str`",
                        ));
                    }
                    cur = self.str_get_1based(sid, path[idx])?;
                    idx += 1;
                }
                Value::List(lid) => {
                    if self.lists[lid.0 as usize].buffer.is_tensor() {
                        let rank = self.lists[lid.0 as usize].buffer.rank();
                        let take = (path.len() - idx).min(rank);
                        let mut coords0 = Vec::with_capacity(take);
                        {
                            let shape = self.lists[lid.0 as usize].buffer.shape();
                            for k in 0..take {
                                let p = path[idx + k];
                                let dim = shape[k];
                                if p < 1 || (p as usize) > dim {
                                    return Err(EvalError::OneBasedIndexOutOfBounds {
                                        index: p,
                                        len: dim,
                                    });
                                }
                                coords0.push((p as usize) - 1);
                            }
                        }
                        if take == rank {
                            let buf = &self.lists[lid.0 as usize].buffer;
                            let flat = match buf {
                                ListBuffer::TensorInt(tb) => tb.flat_index_0based(&coords0),
                                ListBuffer::TensorFloat(tb) => tb.flat_index_0based(&coords0),
                                ListBuffer::TensorGeneric(tb) => tb.flat_index_0based(&coords0),
                                _ => unreachable!(),
                            };
                            cur = buf.tensor_scalar_at_flat(flat);
                        } else {
                            let specs: Vec<IndexSpec> = path[idx..idx + take]
                                .iter()
                                .map(|&p| IndexSpec::Index(p))
                                .collect();
                            cur = self.slice_nd(cur, &specs)?;
                        }
                        idx += take;
                    } else {
                        cur = self.list_get_1based(lid, path[idx])?;
                        idx += 1;
                    }
                }
                _ => {
                    return Err(EvalError::TypeError(
                        "cannot traverse part of an atomic value",
                    ));
                }
            }
        }
        Ok(cur)
    }

    /// Functional structural update across `List`, `Tensor*`, and `Expr` (`SPEC.md` §4.2, Architecture §6.2 & §6.3):
    /// - Uses compacting CoW on `SliceBuf` and `StridedBuf`.
    /// - Transparently demotes a `Tensor*` to a ragged `Generic` list (preserving untouched rows as
    ///   zero-copy `SliceBuf` views!) when a row/cell update changes shape.
    /// - Re-interns updated `Expr` nodes through `app_with_kwargs` to preserve full canonicalization.
    pub fn set_part(
        &mut self,
        target: Value,
        path: &[i64],
        new_val: Value,
    ) -> Result<Value, EvalError> {
        if path.is_empty() {
            return Ok(new_val);
        }

        match target {
            Value::Expr(eid) => {
                let idx1 = path[0];
                let orig_args = self.args_of(eid).to_vec();
                let len = orig_args.len();
                if idx1 < 1 || (idx1 as usize) > len {
                    return Err(EvalError::OneBasedIndexOutOfBounds { index: idx1, len });
                }
                let pos0 = (idx1 as usize) - 1;
                let updated_child = self.set_part(orig_args[pos0], &path[1..], new_val)?;
                if self.logical_eq(updated_child, orig_args[pos0]) {
                    return Ok(target);
                }
                let head = self.node(eid).head;
                let orig_kwargs = self.kwargs_of(eid).to_vec();
                let mut new_args = orig_args;
                new_args[pos0] = updated_child;
                self.app_with_kwargs(head, new_args, orig_kwargs)
            }
            Value::List(lid) => self.set_part_list(lid, path, new_val),
            Value::Str(sid) => {
                if path.len() > 1 {
                    return Err(EvalError::TypeError(
                        "cannot set_part deeper than character level inside `Str`",
                    ));
                }
                let idx1 = path[0];
                let len = self.str_char_len(sid);
                if idx1 < 1 || (idx1 as usize) > len {
                    return Err(EvalError::OneBasedIndexOutOfBounds { index: idx1, len });
                }
                let Value::Str(rep_sid) = new_val else {
                    return Err(EvalError::TypeError(
                        "`set_part` replacement inside `Str` must be a single-character `Str`",
                    ));
                };
                if self.str_char_len(rep_sid) != 1 {
                    return Err(EvalError::DomainError(
                        "`set_part` replacement inside `Str` must have length 1",
                    ));
                }
                let pos0 = (idx1 as usize) - 1;
                let (b0, b1) =
                    self.strings[sid.0 as usize].char_byte_range_0based(pos0, pos0 + 1);
                let same = &self.strings[sid.0 as usize].as_str()[b0..b1]
                    == self.strings[rep_sid.0 as usize].as_str();
                if same {
                    return Ok(target);
                }
                let orig_s = self.strings[sid.0 as usize].as_str().to_string();
                let rep_s = self.strings[rep_sid.0 as usize].as_str().to_string();
                let mut rebuilt = String::with_capacity(orig_s.len() - (b1 - b0) + rep_s.len());
                rebuilt.push_str(&orig_s[..b0]);
                rebuilt.push_str(&rep_s);
                rebuilt.push_str(&orig_s[b1..]);
                Ok(self.intern_str(&rebuilt))
            }
            _ => Err(EvalError::TypeError(
                "cannot set_part inside an atomic value",
            )),
        }
    }

    fn set_part_list(
        &mut self,
        lid: ListId,
        path: &[i64],
        new_val: Value,
    ) -> Result<Value, EvalError> {
        if !self.lists[lid.0 as usize].buffer.is_tensor() {
            let idx1 = path[0];
            let len = self.lists[lid.0 as usize].buffer.len();
            if idx1 < 1 || (idx1 as usize) > len {
                return Err(EvalError::OneBasedIndexOutOfBounds { index: idx1, len });
            }
            let pos0 = (idx1 as usize) - 1;

            if path.len() == 1 {
                return match self.lists[lid.0 as usize].buffer.clone() {
                    ListBuffer::DenseInt(mut sb) => {
                        if let Value::Int(n) = new_val {
                            sb.set_0based(pos0, n);
                            Ok(self.alloc_dense_int(sb))
                        } else {
                            let mut vals: Vec<Value> =
                                sb.as_slice().iter().map(|&x| Value::Int(x)).collect();
                            vals[pos0] = new_val;
                            Ok(self.make_list(vals))
                        }
                    }
                    ListBuffer::DenseFloat(mut sb) => {
                        if let Value::Float(fl) = new_val {
                            sb.set_0based(pos0, fl.get());
                            Ok(self.alloc_dense_float(sb))
                        } else {
                            let mut vals: Vec<Value> =
                                sb.as_slice().iter().map(|&x| Value::float(x)).collect();
                            vals[pos0] = new_val;
                            Ok(self.make_list(vals))
                        }
                    }
                    ListBuffer::RuleSet(mut sb, _) => {
                        if let Value::Rule(rid) = new_val {
                            sb.set_0based(pos0, rid);
                            Ok(self.alloc_ruleset_slice(sb))
                        } else {
                            let mut vals: Vec<Value> =
                                sb.as_slice().iter().map(|&r| Value::Rule(r)).collect();
                            vals[pos0] = new_val;
                            Ok(self.make_list(vals))
                        }
                    }
                    ListBuffer::Generic(mut sb) => {
                        sb.set_0based(pos0, new_val);
                        Ok(self.make_list(sb.as_slice().to_vec()))
                    }
                    _ => unreachable!(),
                };
            }

            // `path.len() > 1` on 1D list: traverse into child at `pos0`.
            let child = self.list_elem_0based(lid, pos0);
            let updated_child = self.set_part(child, &path[1..], new_val)?;
            let mut vals = self.lists[lid.0 as usize].buffer.to_values();
            vals[pos0] = updated_child;
            return Ok(self.make_list(vals));
        }

        // Packed `Tensor*` (`rank >= 2`):
        let shape = self.lists[lid.0 as usize].buffer.shape();
        let rank = shape.len();
        let prefix_k = path.len().min(rank);
        let mut coords0 = Vec::with_capacity(prefix_k);
        for ax in 0..prefix_k {
            let idx1 = path[ax];
            let dim = shape[ax];
            if idx1 < 1 || (idx1 as usize) > dim {
                return Err(EvalError::OneBasedIndexOutOfBounds {
                    index: idx1,
                    len: dim,
                });
            }
            coords0.push((idx1 as usize) - 1);
        }

        // Case C: `path.len() > rank` -> update inside a scalar element (e.g. `Expr` inside `TensorGeneric`).
        if path.len() > rank {
            let scalar = {
                let buf = &self.lists[lid.0 as usize].buffer;
                let flat = match buf {
                    ListBuffer::TensorInt(tb) => tb.flat_index_0based(&coords0),
                    ListBuffer::TensorFloat(tb) => tb.flat_index_0based(&coords0),
                    ListBuffer::TensorGeneric(tb) => tb.flat_index_0based(&coords0),
                    _ => unreachable!(),
                };
                buf.tensor_scalar_at_flat(flat)
            };
            let updated_scalar = self.set_part(scalar, &path[rank..], new_val)?;
            return self.set_part_list(lid, &path[..rank], updated_scalar);
        }

        // Case A: `path.len() == rank` -> replacing a single scalar cell `[i_1, ..., i_K]`.
        if path.len() == rank {
            if !matches!(new_val, Value::List(_)) {
                return match self.lists[lid.0 as usize].buffer.clone() {
                    ListBuffer::TensorInt(mut tb) => {
                        if let Value::Int(n) = new_val {
                            tb.set_0based(&coords0, n);
                            Ok(self.alloc_tensor_int(tb))
                        } else {
                            let mut vals: Vec<Value> = Vec::with_capacity(tb.numel());
                            tb.for_each_logical(|&x| vals.push(Value::Int(x)));
                            let mut gtb = StridedBuf::new_contiguous(vals, tb.shape);
                            gtb.set_0based(&coords0, new_val);
                            Ok(self.alloc_tensor_generic(gtb))
                        }
                    }
                    ListBuffer::TensorFloat(mut tb) => {
                        if let Value::Float(fl) = new_val {
                            tb.set_0based(&coords0, fl.get());
                            Ok(self.alloc_tensor_float(tb))
                        } else {
                            let mut vals: Vec<Value> = Vec::with_capacity(tb.numel());
                            tb.for_each_logical(|&x| vals.push(Value::float(x)));
                            let mut gtb = StridedBuf::new_contiguous(vals, tb.shape);
                            gtb.set_0based(&coords0, new_val);
                            Ok(self.alloc_tensor_generic(gtb))
                        }
                    }
                    ListBuffer::TensorGeneric(mut tb) => {
                        tb.set_0based(&coords0, new_val);
                        Ok(self.alloc_tensor_generic(tb))
                    }
                    _ => unreachable!(),
                };
            }
            // Replacing a scalar cell with a `List` makes the container ragged -> demote!
            return self.demote_tensor_and_set_part(lid, path, new_val);
        }

        // Case B: `path.len() < rank` -> replacing a row or sub-tensor (`expected_sub = &shape[path.len()..]`).
        let expected_sub = &shape[path.len()..];
        let matches_sub_shape = match new_val {
            Value::List(nlid) => self
                .rectangular_child_info(nlid)
                .is_some_and(|(_, s)| s.as_slice() == expected_sub),
            _ => false,
        };

        if !matches_sub_shape {
            // Shape-changing update -> Ragged CoW Demotion preserving untouched rows as zero-copy `SliceBuf` views!
            return self.demote_tensor_and_set_part(lid, path, new_val);
        }

        // Shape-preserving row/sub-tensor replacement!
        let Value::List(nlid) = new_val else {
            unreachable!()
        };
        let (sub_tier, _) = self.rectangular_child_info(nlid).unwrap();
        let sub_numel: usize = expected_sub.iter().copied().product();
        let mut prefix_flat_idx = 0usize;
        let row_strides = StridedBuf::<Value>::row_major_strides(&shape);
        for (c, &st) in coords0.iter().zip(&row_strides) {
            prefix_flat_idx += (*c) * (st as usize);
        }

        match (self.lists[lid.0 as usize].buffer.clone(), sub_tier) {
            (ListBuffer::TensorInt(mut tb), PackTier::Int) => {
                let dst = tb.make_mut_contiguous();
                match self.list_buffer(nlid) {
                    ListBuffer::DenseInt(sb) => {
                        dst[prefix_flat_idx..prefix_flat_idx + sub_numel]
                            .copy_from_slice(sb.as_slice());
                    }
                    ListBuffer::TensorInt(stb) => {
                        let mut k = prefix_flat_idx;
                        stb.for_each_logical(|&x| {
                            dst[k] = x;
                            k += 1;
                        });
                    }
                    _ => unreachable!(),
                }
                Ok(self.alloc_tensor_int(tb))
            }
            (ListBuffer::TensorFloat(mut tb), PackTier::Float) => {
                let dst = tb.make_mut_contiguous();
                match self.list_buffer(nlid) {
                    ListBuffer::DenseFloat(sb) => {
                        dst[prefix_flat_idx..prefix_flat_idx + sub_numel]
                            .copy_from_slice(sb.as_slice());
                    }
                    ListBuffer::TensorFloat(stb) => {
                        let mut k = prefix_flat_idx;
                        stb.for_each_logical(|&x| {
                            dst[k] = x;
                            k += 1;
                        });
                    }
                    _ => unreachable!(),
                }
                Ok(self.alloc_tensor_float(tb))
            }
            (orig_buf, _) => {
                let mut vals = Vec::with_capacity(shape.iter().copied().product());
                match orig_buf {
                    ListBuffer::TensorInt(tb) => {
                        tb.for_each_logical(|&x| vals.push(Value::Int(x)));
                    }
                    ListBuffer::TensorFloat(tb) => {
                        tb.for_each_logical(|&x| vals.push(Value::float(x)));
                    }
                    ListBuffer::TensorGeneric(tb) => {
                        tb.for_each_logical(|&x| vals.push(x));
                    }
                    _ => unreachable!(),
                }
                let mut k = prefix_flat_idx;
                match self.list_buffer(nlid) {
                    ListBuffer::DenseInt(sb) => {
                        for &x in sb.as_slice() {
                            vals[k] = Value::Int(x);
                            k += 1;
                        }
                    }
                    ListBuffer::DenseFloat(sb) => {
                        for &x in sb.as_slice() {
                            vals[k] = Value::float(x);
                            k += 1;
                        }
                    }
                    ListBuffer::Generic(sb) => {
                        vals[prefix_flat_idx..prefix_flat_idx + sub_numel]
                            .copy_from_slice(sb.as_slice());
                    }
                    ListBuffer::TensorInt(stb) => stb.for_each_logical(|&x| {
                        vals[k] = Value::Int(x);
                        k += 1;
                    }),
                    ListBuffer::TensorFloat(stb) => stb.for_each_logical(|&x| {
                        vals[k] = Value::float(x);
                        k += 1;
                    }),
                    ListBuffer::TensorGeneric(stb) => stb.for_each_logical(|&x| {
                        vals[k] = x;
                        k += 1;
                    }),
                    ListBuffer::RuleSet(..) => unreachable!(),
                }
                Ok(self.alloc_tensor_generic(StridedBuf::new_contiguous(vals, shape)))
            }
        }
    }

    /// Demotes axis 0 of a packed `Tensor*` to a list of rows, wrapping every untouched row as a
    /// zero-copy `SliceBuf` (or sub-`StridedBuf`) view. Repacks if the rows are still rectangular.
    fn demote_tensor_and_set_part(
        &mut self,
        lid: ListId,
        path: &[i64],
        new_val: Value,
    ) -> Result<Value, EvalError> {
        let outer_len = self.lists[lid.0 as usize].buffer.len();
        let target_r0 = (path[0] as usize) - 1;
        let mut rows = Vec::with_capacity(outer_len);
        for r0 in 0..outer_len {
            if r0 == target_r0 {
                if path.len() == 1 {
                    rows.push(new_val);
                } else {
                    let sub_view = self.list_elem_0based(lid, r0);
                    let updated_sub = self.set_part(sub_view, &path[1..], new_val)?;
                    rows.push(updated_sub);
                }
            } else {
                rows.push(self.list_elem_0based(lid, r0));
            }
        }
        Ok(self.make_list(rows))
    }

    /// Functional in-place transform `update_part(val, path, f)` (`SPEC.md` §4.2, Architecture §6.3).
    pub fn update_part<F>(
        &mut self,
        target: Value,
        path: &[i64],
        mut f: F,
    ) -> Result<Value, EvalError>
    where
        F: FnMut(&mut DagArena, Value) -> Result<Value, EvalError>,
    {
        let current = self.part(target, path)?;
        let replacement = f(self, current)?;
        self.set_part(target, path, replacement)
    }

    /// Callable (`Rule` / `List<Rule>`) variant of `update_part`.
    pub fn update_part_callable(
        &mut self,
        target: Value,
        path: &[i64],
        callable: Value,
    ) -> Result<Value, EvalError> {
        self.update_part(target, path, |arena, cur| {
            arena.call_callable(callable, &[cur], &[])
        })
    }

    // --- AST Inspection Helpers (`SPEC.md` §4.2) ---

    /// Returns `Some(HeadId)` for `Expr` or `List` (`HeadId::LIST`), and `None` for primitives.
    #[inline]
    pub fn value_head(&self, val: Value) -> Option<HeadId> {
        match val {
            Value::Expr(id) => Some(self.node(id).head),
            Value::List(_) => Some(HeadId::LIST),
            _ => None,
        }
    }

    /// `with_head(e, h)` (`SPEC.md` §4.2): replaces the head of an `Expr` or `List` and re-canonicalizes.
    pub fn with_head(&mut self, val: Value, new_head: HeadId) -> Result<Value, EvalError> {
        match val {
            Value::Expr(id) => {
                let args = self.args_of(id).to_vec();
                let kwargs = self.kwargs_of(id).to_vec();
                self.app_with_kwargs(new_head, args, kwargs)
            }
            Value::List(lid) => {
                let args = self.list_children_values(lid);
                self.app(new_head, args)
            }
            _ => Err(EvalError::TypeError(
                "`with_head` requires an `Expr` or `List`",
            )),
        }
    }

    /// `symbols(e)` (`SPEC.md` §4.2): returns a canonically `SymId`-sorted 1-based `List` of all symbols in `val`.
    pub fn symbols(&mut self, val: Value) -> Value {
        if self.value_bloom(val) == 0 && !matches!(val, Value::Sym(_)) {
            return self.make_list(Vec::new());
        }
        let mut found: HashSet<SymId> = HashSet::new();
        let mut seen_exprs: HashSet<ExprId> = HashSet::new();
        let mut seen_lists: HashSet<ListId> = HashSet::new();
        let mut stack = vec![val];

        while let Some(cur) = stack.pop() {
            match cur {
                Value::Sym(sid) => {
                    found.insert(sid);
                }
                Value::Expr(id) => {
                    if self.node(id).sym_bloom != 0 && seen_exprs.insert(id) {
                        stack.extend_from_slice(self.args_of(id));
                        for &(_, kv) in self.kwargs_of(id) {
                            stack.push(kv);
                        }
                    }
                }
                Value::List(lid)
                    if self.lists[lid.0 as usize].sym_bloom != 0 && seen_lists.insert(lid) =>
                {
                    match &self.lists[lid.0 as usize].buffer {
                        ListBuffer::Generic(sb) => stack.extend_from_slice(sb.as_slice()),
                        ListBuffer::TensorGeneric(tb) => {
                            tb.for_each_logical(|&v| stack.push(v));
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }

        let mut sorted: Vec<SymId> = found.into_iter().collect();
        sorted.sort_unstable();
        let vals: Vec<Value> = sorted.into_iter().map(Value::Sym).collect();
        self.make_list(vals)
    }

    // --- Metadata Transforms: `transpose`, `permute_axes`, `reshape`, `flatten`, `flatten_head`, `chunk` ---

    /// `transpose(M)` (`SPEC.md` §4.3, Architecture §6.2):
    /// Reverses `shape` and `strides` in `O(1)` with zero data copy on packed `Tensor*`.
    pub fn transpose(&mut self, val: Value) -> Result<Value, EvalError> {
        let Value::List(lid) = val else {
            return Err(EvalError::TypeError("`transpose` requires a matrix or tensor"));
        };
        let parent_bloom = self.lists[lid.0 as usize].sym_bloom;
        match self.lists[lid.0 as usize].buffer.clone() {
            ListBuffer::TensorInt(tb) => Ok(self.alloc_tensor_int(tb.transpose())),
            ListBuffer::TensorFloat(tb) => Ok(self.alloc_tensor_float(tb.transpose())),
            ListBuffer::TensorGeneric(tb) => Ok(self.alloc_list_entry(ListEntry::lazy(
                ListBuffer::TensorGeneric(tb.transpose()),
                parent_bloom,
            ))),
            _ => Err(EvalError::TypeError(
                "`transpose` requires a rectangular rank >= 2 matrix or tensor",
            )),
        }
    }

    /// `permute_axes_1based(T, axes)` (`O(1)` zero-copy general N-D transpose using 1-based axis numbers).
    pub fn permute_axes_1based(&mut self, val: Value, axes_1based: &[usize]) -> Result<Value, EvalError> {
        let Value::List(lid) = val else {
            return Err(EvalError::TypeError("`permute_axes` requires a tensor"));
        };
        let mut axes0 = Vec::with_capacity(axes_1based.len());
        for &a in axes_1based {
            if a == 0 {
                return Err(EvalError::DomainError("axis indices in `permute_axes` are 1-based"));
            }
            axes0.push(a - 1);
        }
        let parent_bloom = self.lists[lid.0 as usize].sym_bloom;
        match self.lists[lid.0 as usize].buffer.clone() {
            ListBuffer::TensorInt(tb) => Ok(self.alloc_tensor_int(tb.permute_axes(&axes0)?)),
            ListBuffer::TensorFloat(tb) => Ok(self.alloc_tensor_float(tb.permute_axes(&axes0)?)),
            ListBuffer::TensorGeneric(tb) => Ok(self.alloc_list_entry(ListEntry::lazy(
                ListBuffer::TensorGeneric(tb.permute_axes(&axes0)?),
                parent_bloom,
            ))),
            _ => Err(EvalError::TypeError(
                "`permute_axes` requires a rectangular rank >= 2 tensor",
            )),
        }
    }

    /// `reshape(xs, new_shape)` (`SPEC.md` §4.3, Architecture §6.2):
    /// `O(1)` zero-copy between 1D `SliceBuf` and N-D `StridedBuf` whenever contiguous!
    pub fn reshape(&mut self, val: Value, new_shape: &[usize]) -> Result<Value, EvalError> {
        if new_shape.is_empty() {
            return Err(EvalError::DomainError("`reshape` requires rank >= 1"));
        }
        let target_n = checked_shape_product(new_shape)?;
        let Value::List(lid) = val else {
            return Err(EvalError::TypeError("`reshape` requires a `List`"));
        };
        let parent_bloom = self.lists[lid.0 as usize].sym_bloom;

        match self.lists[lid.0 as usize].buffer.clone() {
            ListBuffer::DenseInt(sb) => {
                if sb.len != target_n {
                    return Err(EvalError::DomainError(
                        "reshape element count does not match source length",
                    ));
                }
                if new_shape.len() == 1 {
                    return Ok(val);
                }
                let strides = StridedBuf::<i64>::row_major_strides(new_shape);
                Ok(self.alloc_tensor_int(StridedBuf::from_parts(
                    sb.data,
                    sb.offset,
                    new_shape.to_vec(),
                    strides,
                )))
            }
            ListBuffer::DenseFloat(sb) => {
                if sb.len != target_n {
                    return Err(EvalError::DomainError(
                        "reshape element count does not match source length",
                    ));
                }
                if new_shape.len() == 1 {
                    return Ok(val);
                }
                let strides = StridedBuf::<f64>::row_major_strides(new_shape);
                Ok(self.alloc_tensor_float(StridedBuf::from_parts(
                    sb.data,
                    sb.offset,
                    new_shape.to_vec(),
                    strides,
                )))
            }
            ListBuffer::TensorInt(tb) => {
                if tb.numel() != target_n {
                    return Err(EvalError::DomainError(
                        "reshape element count does not match source length",
                    ));
                }
                if new_shape.len() == 1 {
                    let sb = if tb.is_contiguous() {
                        SliceBuf::from_arc(tb.data, tb.offset, target_n)
                    } else {
                        SliceBuf::new(tb.to_contiguous_vec())
                    };
                    return Ok(self.alloc_dense_int(sb));
                }
                Ok(self.alloc_tensor_int(tb.reshape(new_shape.to_vec())?))
            }
            ListBuffer::TensorFloat(tb) => {
                if tb.numel() != target_n {
                    return Err(EvalError::DomainError(
                        "reshape element count does not match source length",
                    ));
                }
                if new_shape.len() == 1 {
                    let sb = if tb.is_contiguous() {
                        SliceBuf::from_arc(tb.data, tb.offset, target_n)
                    } else {
                        SliceBuf::new(tb.to_contiguous_vec())
                    };
                    return Ok(self.alloc_dense_float(sb));
                }
                Ok(self.alloc_tensor_float(tb.reshape(new_shape.to_vec())?))
            }
            ListBuffer::TensorGeneric(tb) => {
                if tb.numel() != target_n {
                    return Err(EvalError::DomainError(
                        "reshape element count does not match source length",
                    ));
                }
                if new_shape.len() == 1 {
                    if tb.is_contiguous() {
                        let sb = SliceBuf::from_arc(tb.data, tb.offset, target_n);
                        return Ok(self.alloc_generic_slice_view(sb, parent_bloom));
                    }
                    return Ok(self.make_list(tb.to_contiguous_vec()));
                }
                let reshaped = tb.reshape(new_shape.to_vec())?;
                Ok(self.alloc_list_entry(ListEntry::lazy(
                    ListBuffer::TensorGeneric(reshaped),
                    parent_bloom,
                )))
            }
            ListBuffer::Generic(sb)
                if !sb
                    .as_slice()
                    .iter()
                    .any(|v| matches!(v, Value::List(_) | Value::Rule(_))) =>
            {
                if sb.len != target_n {
                    return Err(EvalError::DomainError(
                        "reshape element count does not match source length",
                    ));
                }
                if new_shape.len() == 1 {
                    return Ok(val);
                }
                if new_shape.contains(&0) {
                    return self.build_zero_dim_shape(new_shape);
                }
                let strides = StridedBuf::<Value>::row_major_strides(new_shape);
                Ok(self.alloc_list_entry(ListEntry::lazy(
                    ListBuffer::TensorGeneric(StridedBuf::from_parts(
                        sb.data,
                        sb.offset,
                        new_shape.to_vec(),
                        strides,
                    )),
                    parent_bloom,
                )))
            }
            _ => {
                // Ragged or RuleSet list: flatten leaf elements first, then reshape!
                let flat = self.flatten(val, None)?;
                let Value::List(flid) = flat else {
                    unreachable!()
                };
                if self.lists[flid.0 as usize].buffer.len() != target_n {
                    return Err(EvalError::DomainError(
                        "reshape element count does not match flattened length",
                    ));
                }
                if new_shape.len() == 1 {
                    return Ok(flat);
                }
                if new_shape.contains(&0) {
                    return self.build_zero_dim_shape(new_shape);
                }
                let still_has_rules = match &self.lists[flid.0 as usize].buffer {
                    ListBuffer::RuleSet(..) => true,
                    ListBuffer::Generic(sb) => {
                        sb.as_slice().iter().any(|v| matches!(v, Value::Rule(_)))
                    }
                    _ => false,
                };
                if still_has_rules {
                    return self.reshape_nested_cells(flat, new_shape);
                }
                self.reshape(flat, new_shape)
            }
        }
    }

    /// `flatten(list, max_depth)` (`SPEC.md` §4.3, Architecture §6.3):
    /// - Zero-copy `SliceBuf`/`StridedBuf` fast-path on contiguous `Tensor*`!
    /// - Two-pass exact-capacity allocation with homogeneous `extend_from_slice` (`memcpy`) fast-path on nested lists.
    pub fn flatten(&mut self, val: Value, max_depth: Option<usize>) -> Result<Value, EvalError> {
        let Value::List(lid) = val else {
            return Err(EvalError::TypeError("`flatten` requires a `List`"));
        };
        if max_depth == Some(0) {
            return Ok(val);
        }

        let parent_bloom = self.lists[lid.0 as usize].sym_bloom;
        match self.lists[lid.0 as usize].buffer.clone() {
            ListBuffer::DenseInt(_) | ListBuffer::DenseFloat(_) | ListBuffer::RuleSet(..) => {
                return Ok(val);
            }
            ListBuffer::Generic(sb)
                if !sb.as_slice().iter().any(|v| matches!(v, Value::List(_))) =>
            {
                return Ok(val);
            }
            ListBuffer::TensorInt(tb) => {
                let rank = tb.rank();
                let d = max_depth.unwrap_or(rank - 1).min(rank - 1);
                if d == rank - 1 {
                    let n = tb.numel();
                    let sb = if tb.is_contiguous() {
                        SliceBuf::from_arc(tb.data, tb.offset, n)
                    } else {
                        SliceBuf::new(tb.to_contiguous_vec())
                    };
                    return Ok(self.alloc_dense_int(sb));
                }
                let collapsed: usize = tb.shape[..=d].iter().copied().product();
                let mut new_shape = Vec::with_capacity(rank - d);
                new_shape.push(collapsed);
                new_shape.extend_from_slice(&tb.shape[d + 1..]);
                return Ok(self.alloc_tensor_int(tb.reshape(new_shape)?));
            }
            ListBuffer::TensorFloat(tb) => {
                let rank = tb.rank();
                let d = max_depth.unwrap_or(rank - 1).min(rank - 1);
                if d == rank - 1 {
                    let n = tb.numel();
                    let sb = if tb.is_contiguous() {
                        SliceBuf::from_arc(tb.data, tb.offset, n)
                    } else {
                        SliceBuf::new(tb.to_contiguous_vec())
                    };
                    return Ok(self.alloc_dense_float(sb));
                }
                let collapsed: usize = tb.shape[..=d].iter().copied().product();
                let mut new_shape = Vec::with_capacity(rank - d);
                new_shape.push(collapsed);
                new_shape.extend_from_slice(&tb.shape[d + 1..]);
                return Ok(self.alloc_tensor_float(tb.reshape(new_shape)?));
            }
            ListBuffer::TensorGeneric(tb) => {
                let rank = tb.rank();
                let has_nested_list = max_depth.is_none_or(|md| md >= rank)
                    && {
                        let mut any_list = false;
                        tb.for_each_logical(|&v| {
                            if matches!(v, Value::List(_)) {
                                any_list = true;
                            }
                        });
                        any_list
                    };
                if !has_nested_list {
                    let d = max_depth.unwrap_or(rank - 1).min(rank - 1);
                    if d == rank - 1 {
                        let n = tb.numel();
                        if tb.is_contiguous() {
                            let sb = SliceBuf::from_arc(tb.data, tb.offset, n);
                            return Ok(self.alloc_generic_slice_view(sb, parent_bloom));
                        }
                        return Ok(self.make_list(tb.to_contiguous_vec()));
                    }
                    let collapsed: usize = tb.shape[..=d].iter().copied().product();
                    let mut new_shape = Vec::with_capacity(rank - d);
                    new_shape.push(collapsed);
                    new_shape.extend_from_slice(&tb.shape[d + 1..]);
                    let reshaped = tb.reshape(new_shape)?;
                    return Ok(self.alloc_list_entry(ListEntry::lazy(
                        ListBuffer::TensorGeneric(reshaped),
                        parent_bloom,
                    )));
                }
            }
            ListBuffer::Generic(_) => {}
        }

        // Two-pass exact-capacity flattening for ragged `Generic` lists:
        // Pass 1: Compute exact element count and homogeneous primitive tier (`AllInt`, `AllFloat`, or `Mixed`).
        #[derive(Copy, Clone, Eq, PartialEq)]
        enum FlatKind {
            Empty,
            AllInt,
            AllFloat,
            Mixed,
        }
        impl FlatKind {
            #[inline]
            fn record(&mut self, k: Self) {
                *self = match (*self, k) {
                    (Self::Empty, other) => other,
                    (a, b) if a == b => a,
                    _ => Self::Mixed,
                };
            }
        }

        fn pass1_measure(
            arena: &DagArena,
            lid: ListId,
            rem_depth: Option<usize>,
            memo: &mut HashMap<(ListId, Option<usize>), (usize, FlatKind)>,
        ) -> Result<(usize, FlatKind), EvalError> {
            if let Some(&cached) = memo.get(&(lid, rem_depth)) {
                return Ok(cached);
            }
            let mut exact_len = 0usize;
            let mut kind = FlatKind::Empty;
            let add_len = |cur: &mut usize, n: usize| -> Result<(), EvalError> {
                *cur = check_list_len(cur.saturating_add(n))?;
                Ok(())
            };

            match arena.list_buffer(lid) {
                ListBuffer::DenseInt(sb) => {
                    add_len(&mut exact_len, sb.len)?;
                    if sb.len > 0 {
                        kind.record(FlatKind::AllInt);
                    }
                }
                ListBuffer::DenseFloat(sb) => {
                    add_len(&mut exact_len, sb.len)?;
                    if sb.len > 0 {
                        kind.record(FlatKind::AllFloat);
                    }
                }
                ListBuffer::RuleSet(sb, _) => {
                    add_len(&mut exact_len, sb.len)?;
                    if sb.len > 0 {
                        kind.record(FlatKind::Mixed);
                    }
                }
                ListBuffer::TensorInt(tb) => {
                    let rank = tb.rank();
                    let flatten_axes = rem_depth.unwrap_or(rank).min(rank - 1);
                    if flatten_axes == rank - 1 {
                        let n = tb.numel();
                        add_len(&mut exact_len, n)?;
                        if n > 0 {
                            kind.record(FlatKind::AllInt);
                        }
                    } else {
                        let sub_rows: usize = tb.shape[..=flatten_axes].iter().copied().product();
                        add_len(&mut exact_len, sub_rows)?;
                        if sub_rows > 0 {
                            kind.record(FlatKind::Mixed);
                        }
                    }
                }
                ListBuffer::TensorFloat(tb) => {
                    let rank = tb.rank();
                    let flatten_axes = rem_depth.unwrap_or(rank).min(rank - 1);
                    if flatten_axes == rank - 1 {
                        let n = tb.numel();
                        add_len(&mut exact_len, n)?;
                        if n > 0 {
                            kind.record(FlatKind::AllFloat);
                        }
                    } else {
                        let sub_rows: usize = tb.shape[..=flatten_axes].iter().copied().product();
                        add_len(&mut exact_len, sub_rows)?;
                        if sub_rows > 0 {
                            kind.record(FlatKind::Mixed);
                        }
                    }
                }
                ListBuffer::TensorGeneric(tb) => {
                    let rank = tb.rank();
                    match rem_depth {
                        Some(d) if d < rank - 1 => {
                            let sub_rows: usize = tb.shape[..=d].iter().copied().product();
                            add_len(&mut exact_len, sub_rows)?;
                            if sub_rows > 0 {
                                kind.record(FlatKind::Mixed);
                            }
                        }
                        Some(d) if d == rank - 1 => {
                            add_len(&mut exact_len, tb.numel())?;
                            tb.for_each_logical(|&v| match v {
                                Value::Int(_) => kind.record(FlatKind::AllInt),
                                Value::Float(_) => kind.record(FlatKind::AllFloat),
                                _ => kind.record(FlatKind::Mixed),
                            });
                        }
                        _ => {
                            let next_d = rem_depth.map(|d| d - rank);
                            let mut cells = Vec::with_capacity(tb.numel());
                            tb.for_each_logical(|&v| cells.push(v));
                            for v in cells {
                                match v {
                                    Value::List(clid) => {
                                        let (cl, ck) =
                                            pass1_measure(arena, clid, next_d, memo)?;
                                        add_len(&mut exact_len, cl)?;
                                        kind.record(ck);
                                    }
                                    Value::Int(_) => {
                                        add_len(&mut exact_len, 1)?;
                                        kind.record(FlatKind::AllInt);
                                    }
                                    Value::Float(_) => {
                                        add_len(&mut exact_len, 1)?;
                                        kind.record(FlatKind::AllFloat);
                                    }
                                    _ => {
                                        add_len(&mut exact_len, 1)?;
                                        kind.record(FlatKind::Mixed);
                                    }
                                }
                            }
                        }
                    }
                }
                ListBuffer::Generic(sb) => {
                    for &v in sb.as_slice() {
                        match (v, rem_depth) {
                            (Value::List(_), Some(0)) => {
                                add_len(&mut exact_len, 1)?;
                                kind.record(FlatKind::Mixed);
                            }
                            (Value::List(clid), Some(d)) => {
                                let (cl, ck) = pass1_measure(arena, clid, Some(d - 1), memo)?;
                                add_len(&mut exact_len, cl)?;
                                kind.record(ck);
                            }
                            (Value::List(clid), None) => {
                                let (cl, ck) = pass1_measure(arena, clid, None, memo)?;
                                add_len(&mut exact_len, cl)?;
                                kind.record(ck);
                            }
                            (Value::Int(_), _) => {
                                add_len(&mut exact_len, 1)?;
                                kind.record(FlatKind::AllInt);
                            }
                            (Value::Float(_), _) => {
                                add_len(&mut exact_len, 1)?;
                                kind.record(FlatKind::AllFloat);
                            }
                            _ => {
                                add_len(&mut exact_len, 1)?;
                                kind.record(FlatKind::Mixed);
                            }
                        }
                    }
                }
            }

            memo.insert((lid, rem_depth), (exact_len, kind));
            Ok((exact_len, kind))
        }

        let mut measure_memo = HashMap::new();
        let (exact_len, kind) = pass1_measure(self, lid, max_depth, &mut measure_memo)?;
        if exact_len == 0 {
            return Ok(self.make_list(Vec::new()));
        }

        // Pass 2: Fill pre-allocated homogeneous `Vec<i64>` / `Vec<f64>` (via `extend_from_slice` `memcpy`!)
        // or `Vec<Value>`.
        match kind {
            FlatKind::AllInt => {
                let mut out = Vec::with_capacity(exact_len);
                fn fill_ints(
                    arena: &DagArena,
                    lid: ListId,
                    rem_depth: Option<usize>,
                    out: &mut Vec<i64>,
                ) {
                    match arena.list_buffer(lid) {
                        ListBuffer::DenseInt(sb) => out.extend_from_slice(sb.as_slice()),
                        ListBuffer::TensorInt(tb) => {
                            if tb.is_contiguous() {
                                let n = tb.numel();
                                out.extend_from_slice(&tb.data[tb.offset..tb.offset + n]);
                            } else {
                                tb.for_each_logical(|&x| out.push(x));
                            }
                        }
                        ListBuffer::TensorGeneric(tb) => {
                            let next_d = rem_depth.map(|d| d.saturating_sub(tb.rank()));
                            tb.for_each_logical(|&v| match v {
                                Value::Int(n) => out.push(n),
                                Value::List(clid) => fill_ints(arena, clid, next_d, out),
                                _ => unreachable!(),
                            });
                        }
                        ListBuffer::Generic(sb) => {
                            let next_d = rem_depth.map(|d| d.saturating_sub(1));
                            for &v in sb.as_slice() {
                                match v {
                                    Value::Int(n) => out.push(n),
                                    Value::List(clid) => fill_ints(arena, clid, next_d, out),
                                    _ => unreachable!(),
                                }
                            }
                        }
                        _ => unreachable!(),
                    }
                }
                fill_ints(self, lid, max_depth, &mut out);
                Ok(self.alloc_dense_int(SliceBuf::new(out)))
            }
            FlatKind::AllFloat => {
                let mut out = Vec::with_capacity(exact_len);
                fn fill_floats(
                    arena: &DagArena,
                    lid: ListId,
                    rem_depth: Option<usize>,
                    out: &mut Vec<f64>,
                ) {
                    match arena.list_buffer(lid) {
                        ListBuffer::DenseFloat(sb) => out.extend_from_slice(sb.as_slice()),
                        ListBuffer::TensorFloat(tb) => {
                            if tb.is_contiguous() {
                                let n = tb.numel();
                                out.extend_from_slice(&tb.data[tb.offset..tb.offset + n]);
                            } else {
                                tb.for_each_logical(|&x| out.push(x));
                            }
                        }
                        ListBuffer::TensorGeneric(tb) => {
                            let next_d = rem_depth.map(|d| d.saturating_sub(tb.rank()));
                            tb.for_each_logical(|&v| match v {
                                Value::Float(fl) => out.push(fl.get()),
                                Value::List(clid) => fill_floats(arena, clid, next_d, out),
                                _ => unreachable!(),
                            });
                        }
                        ListBuffer::Generic(sb) => {
                            let next_d = rem_depth.map(|d| d.saturating_sub(1));
                            for &v in sb.as_slice() {
                                match v {
                                    Value::Float(fl) => out.push(fl.get()),
                                    Value::List(clid) => fill_floats(arena, clid, next_d, out),
                                    _ => unreachable!(),
                                }
                            }
                        }
                        _ => unreachable!(),
                    }
                }
                fill_floats(self, lid, max_depth, &mut out);
                Ok(self.alloc_dense_float(SliceBuf::new(out)))
            }
            FlatKind::Mixed | FlatKind::Empty => {
                let mut out = Vec::with_capacity(exact_len);
                fn fill_values(
                    arena: &mut DagArena,
                    lid: ListId,
                    rem_depth: Option<usize>,
                    out: &mut Vec<Value>,
                ) -> Result<(), EvalError> {
                    if arena.lists[lid.0 as usize].buffer.is_tensor() {
                        let rank = arena.lists[lid.0 as usize].buffer.rank();
                        match rem_depth {
                            // `lid`'s own brackets are already being removed, so its rows are the items.
                            Some(0) => {
                                out.extend(arena.list_children_values(lid));
                                return Ok(());
                            }
                            Some(d) if d < rank => {
                                let flattened = arena.flatten(Value::List(lid), Some(d))?;
                                let Value::List(flid) = flattened else {
                                    unreachable!()
                                };
                                out.extend(arena.list_children_values(flid));
                                return Ok(());
                            }
                            _ => {
                                let next_d = rem_depth.map(|d| d - rank);
                                let mut scalars = Vec::new();
                                match &arena.lists[lid.0 as usize].buffer {
                                    ListBuffer::TensorInt(tb) => {
                                        tb.for_each_logical(|&x| scalars.push(Value::Int(x)));
                                    }
                                    ListBuffer::TensorFloat(tb) => {
                                        tb.for_each_logical(|&x| scalars.push(Value::float(x)));
                                    }
                                    ListBuffer::TensorGeneric(tb) => {
                                        tb.for_each_logical(|&x| scalars.push(x));
                                    }
                                    _ => unreachable!(),
                                }
                                for s in scalars {
                                    if let Value::List(clid) = s {
                                        fill_values(arena, clid, next_d, out)?;
                                    } else {
                                        out.push(s);
                                    }
                                }
                                return Ok(());
                            }
                        }
                    }

                    let items = arena.lists[lid.0 as usize].buffer.to_values();
                    for v in items {
                        match (v, rem_depth) {
                            (Value::List(_), Some(0)) => out.push(v),
                            (Value::List(clid), Some(d)) => {
                                fill_values(arena, clid, Some(d - 1), out)?;
                            }
                            (Value::List(clid), None) => {
                                fill_values(arena, clid, None, out)?;
                            }
                            (other, _) => out.push(other),
                        }
                    }
                    Ok(())
                }
                fill_values(self, lid, max_depth, &mut out)?;
                Ok(self.make_list(out))
            }
        }
    }

    /// `flatten_head(expr, head)` (`SPEC.md` §4.3, Architecture §6.3):
    /// Flattens nested occurrences of `head` across the DAG with `ExprId` memoization.
    pub fn flatten_head(&mut self, root: Value, target_head: HeadId) -> Result<Value, EvalError> {
        if target_head == HeadId::LIST {
            return if matches!(root, Value::List(_)) {
                self.flatten(root, None)
            } else {
                Ok(root)
            };
        }

        let mut memo: std::collections::HashMap<ExprId, Value> = std::collections::HashMap::new();
        let mut stack: Vec<(ExprId, bool)> = Vec::new();
        let Value::Expr(root_id) = root else {
            return Ok(root);
        };
        stack.push((root_id, false));

        while let Some((eid, expanded)) = stack.pop() {
            if memo.contains_key(&eid) {
                continue;
            }
            if !expanded {
                stack.push((eid, true));
                for &(_, kv) in self.kwargs_of(eid).iter().rev() {
                    if let Value::Expr(cid) = kv {
                        if !memo.contains_key(&cid) {
                            stack.push((cid, false));
                        }
                    }
                }
                for &arg in self.args_of(eid).iter().rev() {
                    if let Value::Expr(cid) = arg {
                        if !memo.contains_key(&cid) {
                            stack.push((cid, false));
                        }
                    }
                }
            } else {
                let head = self.node(eid).head;
                let orig_args = self.args_of(eid).to_vec();
                let orig_kwargs = self.kwargs_of(eid).to_vec();
                let mut changed = false;

                let mut new_kwargs = Vec::with_capacity(orig_kwargs.len());
                for (k, kv) in orig_kwargs {
                    let mkv = match kv {
                        Value::Expr(cid) => memo[&cid],
                        other => other,
                    };
                    if mkv != kv {
                        changed = true;
                    }
                    new_kwargs.push((k, mkv));
                }

                let mut flat_args = Vec::with_capacity(orig_args.len());
                let flatten_here = head == target_head && new_kwargs.is_empty();
                for arg in orig_args {
                    let marg = match arg {
                        Value::Expr(cid) => memo[&cid],
                        other => other,
                    };
                    if marg != arg {
                        changed = true;
                    }
                    if flatten_here {
                        if let Value::Expr(mcid) = marg {
                            let mn = self.node(mcid);
                            if mn.head == target_head && mn.kwargs.len == 0 {
                                flat_args.extend_from_slice(self.args_of(mcid));
                                changed = true;
                                continue;
                            }
                        }
                    }
                    flat_args.push(marg);
                }

                let rebuilt = if changed {
                    self.app_with_kwargs(head, flat_args, new_kwargs)?
                } else {
                    Value::Expr(eid)
                };
                memo.insert(eid, rebuilt);
            }
        }

        Ok(memo[&root_id])
    }

    /// `chunk(xs_or_str, size, step)` (`SPEC.md` §4.3):
    /// - Zero-copy `StridedBuf` view when partitioning/windowing uniform chunks over 1D numeric/generic buffers!
    /// - Zero-copy `SliceBuf` / `StrEntry` sub-views on remainder chunks and `Str` inputs!
    pub fn chunk(
        &mut self,
        val: Value,
        size: usize,
        step: Option<usize>,
    ) -> Result<Value, EvalError> {
        if size == 0 || step == Some(0) {
            return Err(EvalError::DomainError("`chunk` size and step must be >= 1"));
        }
        if let Value::Str(sid) = val {
            let len = self.str_char_len(sid);
            if len == 0 {
                return Ok(self.make_list(Vec::new()));
            }
            let st = step.unwrap_or(size);
            if step.is_some() {
                if len < size {
                    return Ok(self.make_list(Vec::new()));
                }
                let num_windows = (len - size) / st + 1;
                let mut windows = Vec::with_capacity(num_windows);
                let mut pos0 = 0usize;
                for _ in 0..num_windows {
                    windows.push(self.intern_str_char_slice(sid, pos0, size));
                    pos0 = pos0.saturating_add(st);
                }
                return Ok(self.make_list(windows));
            }
            let mut chunks = Vec::with_capacity(len.div_ceil(size));
            let mut pos0 = 0usize;
            while pos0 < len {
                let win = size.min(len - pos0);
                chunks.push(self.intern_str_char_slice(sid, pos0, win));
                pos0 = pos0.saturating_add(size);
            }
            return Ok(self.make_list(chunks));
        }
        let Value::List(lid) = val else {
            return Err(EvalError::TypeError("`chunk` requires a `List` or `Str`"));
        };
        let len = self.lists[lid.0 as usize].buffer.len();
        if len == 0 {
            return Ok(self.make_list(Vec::new()));
        }

        let st = step.unwrap_or(size);
        let exact_windows = step.is_some() || len.is_multiple_of(size);

        if exact_windows {
            if len < size {
                return Ok(self.make_list(Vec::new()));
            }
            let num_windows = (len - size) / st + 1;
            let parent_bloom = self.lists[lid.0 as usize].sym_bloom;
            match self.lists[lid.0 as usize].buffer.clone() {
                ListBuffer::DenseInt(sb) => {
                    let tb = StridedBuf::from_parts(
                        sb.data,
                        sb.offset,
                        vec![num_windows, size],
                        vec![st as isize, 1],
                    );
                    return Ok(self.alloc_tensor_int(tb));
                }
                ListBuffer::DenseFloat(sb) => {
                    let tb = StridedBuf::from_parts(
                        sb.data,
                        sb.offset,
                        vec![num_windows, size],
                        vec![st as isize, 1],
                    );
                    return Ok(self.alloc_tensor_float(tb));
                }
                ListBuffer::Generic(sb)
                    if !sb
                        .as_slice()
                        .iter()
                        .any(|v| matches!(v, Value::List(_) | Value::Rule(_))) =>
                {
                    let tb = StridedBuf::from_parts(
                        sb.data,
                        sb.offset,
                        vec![num_windows, size],
                        vec![st as isize, 1],
                    );
                    return Ok(self.alloc_list_entry(ListEntry::lazy(
                        ListBuffer::TensorGeneric(tb),
                        parent_bloom,
                    )));
                }
                _ => {
                    let mut windows = Vec::with_capacity(num_windows);
                    let mut pos = 1i64;
                    for _ in 0..num_windows {
                        let end = pos + (size as i64) - 1;
                        windows.push(self.list_slice_1based_zero_copy(lid, pos, end)?);
                        pos = pos.saturating_add(st as i64);
                    }
                    return Ok(self.make_list(windows));
                }
            }
        }

        // `step.is_none()` and `len % size != 0`: include final shorter remainder chunk as zero-copy `SliceBuf`!
        let mut chunks = Vec::with_capacity(len.div_ceil(size));
        let mut start = 1i64;
        while (start as usize) <= len {
            let end = (start as usize).saturating_add(size - 1).min(len) as i64;
            chunks.push(self.list_slice_1based_zero_copy(lid, start, end)?);
            start = start.saturating_add(size as i64);
        }
        Ok(self.make_list(chunks))
    }

    // --- Eager List & Matrix Generators (`SPEC.md` §4.3, Architecture §6.3) ---

    /// `range(start, stop, step)` (`a..b` or `range(start, stop, step: s)` — inclusive endpoints matching 1-based indexing).
    pub fn range(&mut self, start: Value, stop: Value, step: Value) -> Result<Value, EvalError> {
        if step.is_exact_zero() || self.is_inexact_zero(step) {
            return Err(EvalError::DomainError("`range` step cannot be zero"));
        }
        if !start.is_number() || !stop.is_number() || !step.is_number() {
            return Err(EvalError::TypeError("`range` arguments must be numeric"));
        }

        // Fast single-pass unboxed `DenseInt` path:
        if let (Value::Int(a), Value::Int(b), Value::Int(s)) = (start, stop, step) {
            return self.range_int(a, b, s);
        }

        // Fast single-pass unboxed `DenseFloat` path when any operand is `Float(f64)` and all fit normal `f64`:
        if self.can_use_f64_grid(&[start, stop, step]) {
            let a = self.as_f64_lossy(start).unwrap();
            let b = self.as_f64_lossy(stop).unwrap();
            let s = self.as_f64_lossy(step).unwrap();
            if !a.is_finite() || !b.is_finite() || !s.is_finite() {
                return Err(EvalError::DomainError(
                    "`range` requires finite floating-point bounds and step",
                ));
            }
            if (s > 0.0 && a > b) || (s < 0.0 && a < b) {
                return Ok(self.make_list(Vec::new()));
            }
            if a == b {
                return Ok(self.alloc_dense_float(SliceBuf::new(vec![a])));
            }
            let span = b - a;
            let raw_steps = if span.is_finite() {
                (span / s).floor()
            } else {
                (b / s - a / s).floor()
            };
            if raw_steps >= MAX_LIST_LEN as f64 {
                return Err(EvalError::SizeLimitExceeded { max: MAX_LIST_LEN });
            }
            // `(0.3 - 0.0) / 0.1` is just below 3, so also try one step more. The endpoint counts as
            // reached if it is overshot only by rounding error, and is then emitted as exactly `stop`.
            let tol = (1e-12 * s.abs())
                .max(4.0 * f64::EPSILON * a.abs().max(b.abs()))
                .min(0.25 * s.abs());
            let overshoot = |k: usize| {
                let cur = a + (k as f64) * s;
                if !cur.is_finite() {
                    f64::INFINITY
                } else {
                    (cur - b) * s.signum()
                }
            };
            let mut last_k = raw_steps as usize + 1;
            while last_k > 0 && overshoot(last_k) > tol {
                last_k -= 1;
            }
            let mut out = Vec::with_capacity(last_k + 1);
            for k in 0..last_k {
                out.push(a + (k as f64) * s);
            }
            out.push(if overshoot(last_k) > 0.0 {
                b
            } else {
                a + (last_k as f64) * s
            });
            return Ok(self.alloc_dense_float(SliceBuf::new(out)));
        }

        // General `BigInt` / `Rational` / `BigFloat` range:
        if self.is_nonfinite_inexact(start)
            || self.is_nonfinite_inexact(stop)
            || self.is_nonfinite_inexact(step)
        {
            return Err(EvalError::DomainError(
                "`range` requires finite bounds and step",
            ));
        }
        let s_pos = self.numeric_cmp(step, Value::Int(0)) == Some(Ordering::Greater);
        // Promote `start` and `stop` to the working Model A precision (`Exact` when all are exact).
        let zero_probe = self.model_a_zero_probe(&[start, stop, step]);
        let start_out = self.add_numbers(start, zero_probe)?;
        let stop_out = self.add_numbers(stop, zero_probe)?;

        let init_ord = self.numeric_cmp(start_out, stop_out).unwrap();
        if (s_pos && init_ord == Ordering::Greater) || (!s_pos && init_ord == Ordering::Less) {
            return Ok(self.make_list(Vec::new()));
        }
        if init_ord == Ordering::Equal {
            return Ok(self.make_list(vec![start_out]));
        }
        let neg_start = self.mul_numbers(Value::Int(-1), start_out)?;
        let span = self.add_numbers(stop_out, neg_start)?;
        let steps = self.div(span, step)?;
        if self.as_f64_lossy(steps).is_none_or(|n| n >= MAX_LIST_LEN as f64) {
            return Err(EvalError::SizeLimitExceeded { max: MAX_LIST_LEN });
        }
        let tol = self.range_rounding_tolerance(start_out, stop_out, step)?;
        let mut acc = ElementsAcc::with_capacity(16);
        let mut k: i64 = 0;
        loop {
            let offset = self.mul_numbers(Value::Int(k), step)?;
            let cur = self.add_numbers(start_out, offset)?;
            let ord = self.numeric_cmp(cur, stop_out).unwrap();
            if (s_pos && ord == Ordering::Greater) || (!s_pos && ord == Ordering::Less) {
                // Overshot `stop`: still the endpoint if only rounding error carried us past it.
                if let Some(tol) = tol {
                    let neg_stop = self.mul_numbers(Value::Int(-1), stop_out)?;
                    let diff = self.add_numbers(cur, neg_stop)?;
                    let sign = Value::Int(if s_pos { 1 } else { -1 });
                    let overshoot = self.mul_numbers(sign, diff)?;
                    if self.numeric_cmp(overshoot, tol) != Some(Ordering::Greater) {
                        check_list_len(acc.len() + 1)?;
                        acc.push(stop_out);
                    }
                }
                break;
            }
            check_list_len(acc.len() + 1)?;
            acc.push(cur);
            k = k.checked_add(1).ok_or(EvalError::IntegerOverflow)?;
        }
        Ok(acc.finish_1d(self))
    }

    /// Returns exact `0` when all `vals` are exact, or inexact `0.0` at `min(p_i)` when any is inexact.
    fn model_a_zero_probe(&mut self, vals: &[Value]) -> Value {
        let mut min_prec: Option<u64> = None;
        let mut has_f64 = false;
        for &v in vals {
            match v {
                Value::Float(_) => {
                    has_f64 = true;
                    min_prec = Some(min_prec.map_or(53, |p| p.min(53)));
                }
                Value::BigFloat(id) => {
                    let p = self.bigfloat_val(id).prec();
                    min_prec = Some(min_prec.map_or(p, |cur| cur.min(p)));
                }
                _ => {}
            }
        }
        match min_prec {
            None => Value::Int(0),
            Some(53) if has_f64 => Value::float(0.0),
            Some(p) => self.intern_bigfloat(crate::BigFloatVal::from_f64(0.0, p)),
        }
    }

    /// How far a `range` element may pass `stop` through rounding alone: a few ulps of the larger bound
    /// at the working precision, capped at a quarter step. `None` if all operands are exact.
    fn range_rounding_tolerance(
        &mut self,
        start: Value,
        stop: Value,
        step: Value,
    ) -> Result<Option<Value>, EvalError> {
        let prec = [start, stop, step]
            .into_iter()
            .filter_map(|v| match v {
                Value::BigFloat(id) => Some(self.bigfloat_val(id).prec()),
                Value::Float(_) => Some(53),
                _ => None,
            })
            .min();
        let Some(prec) = prec else {
            return Ok(None);
        };
        let (abs_start, abs_stop, abs_step) = (self.abs(start)?, self.abs(stop)?, self.abs(step)?);
        let bound = match self.numeric_cmp(abs_start, abs_stop) {
            Some(Ordering::Greater) => abs_start,
            _ => abs_stop,
        };
        let ulp_exp = i64::try_from(prec).map_err(|_| EvalError::IntegerOverflow)? - 3;
        let ulps = self.pow(Value::Int(2), Value::Int(-ulp_exp))?;
        let tol = self.mul_numbers(bound, ulps)?;
        let quarter = self.rational(1, 4)?;
        let cap = self.mul_numbers(abs_step, quarter)?;
        Ok(Some(match self.numeric_cmp(tol, cap) {
            Some(Ordering::Greater) => cap,
            _ => tol,
        }))
    }

    /// Convenience unboxed integer range `start..=stop` by `step`.
    pub fn range_int(&mut self, start: i64, stop: i64, step: i64) -> Result<Value, EvalError> {
        if step == 0 {
            return Err(EvalError::DomainError("`range` step cannot be zero"));
        }
        let a = start as i128;
        let b = stop as i128;
        let s = step as i128;
        if (s > 0 && a > b) || (s < 0 && a < b) {
            return Ok(self.make_list(Vec::new()));
        }
        let diff = (b - a).unsigned_abs();
        let step_abs = s.unsigned_abs();
        let count_u128 = diff / step_abs + 1;
        let count = check_list_len(usize::try_from(count_u128).unwrap_or(usize::MAX))?;
        let mut out = Vec::with_capacity(count);
        let mut cur = a;
        for _ in 0..count {
            out.push(cur as i64);
            cur += s;
        }
        Ok(self.alloc_dense_int(SliceBuf::new(out)))
    }

    /// `linspace(start, stop, n)` (`SPEC.md` §4.3, Architecture §6.3):
    /// Produces `DenseFloat` on float inputs, and exact `Int`/`Rational`/symbolic grids on exact/symbolic inputs.
    pub fn linspace(&mut self, start: Value, stop: Value, n: usize) -> Result<Value, EvalError> {
        check_list_len(n)?;
        if n == 0 {
            return Ok(self.make_list(Vec::new()));
        }
        if n == 1 {
            return Ok(self.make_list(vec![start]));
        }

        if self.can_use_f64_grid(&[start, stop]) {
            let a = self.as_f64_lossy(start).unwrap();
            let b = self.as_f64_lossy(stop).unwrap();
            if !a.is_finite() || !b.is_finite() {
                return Err(EvalError::DomainError(
                    "`linspace` requires finite floating-point bounds",
                ));
            }
            let denom = (n - 1) as f64;
            let span = b - a;
            let mut out = Vec::with_capacity(n);
            out.push(a);
            for k in 1..n - 1 {
                let t = (k as f64) / denom;
                out.push(if span.is_finite() {
                    a + span * t
                } else {
                    (1.0 - t) * a + t * b
                });
            }
            out.push(b);
            return Ok(self.alloc_dense_float(SliceBuf::new(out)));
        }

        if self.is_nonfinite_inexact(start) || self.is_nonfinite_inexact(stop) {
            return Err(EvalError::DomainError(
                "`linspace` requires finite floating-point bounds",
            ));
        }
        // Exact numeric, `BigFloat`, or symbolic `start + k / (n - 1) * (stop - start)`:
        let (start_out, stop_out) = if start.is_number() && stop.is_number() {
            let zp = self.model_a_zero_probe(&[start, stop]);
            (self.add_numbers(start, zp)?, self.add_numbers(stop, zp)?)
        } else {
            (start, stop)
        };
        let span = self.sub(stop_out, start_out)?;
        let denom_i64 = i64::try_from(n - 1).map_err(|_| EvalError::IntegerOverflow)?;
        let denom_val = Value::Int(denom_i64);
        let mut acc = ElementsAcc::with_capacity(n);
        acc.push(start_out);
        for k in 1..n - 1 {
            let frac = self.div(Value::Int(k as i64), denom_val)?;
            let delta = self.mul(frac, span)?;
            acc.push(self.add(start_out, delta)?);
        }
        acc.push(stop_out);
        Ok(acc.finish_1d(self))
    }

    /// `logspace(start, stop, n)` (`SPEC.md` §4.3): generates `[10^x_1, ..., 10^x_n]` over `linspace(start, stop, n)`.
    pub fn logspace(&mut self, start: Value, stop: Value, n: usize) -> Result<Value, EvalError> {
        let exponents = self.linspace(start, stop, n)?;
        let Value::List(lid) = exponents else {
            unreachable!()
        };
        if let ListBuffer::DenseFloat(sb) = self.list_buffer(lid).clone() {
            let mut out = Vec::with_capacity(sb.len);
            for &x in sb.as_slice() {
                out.push(10.0_f64.powf(x));
            }
            return Ok(self.alloc_dense_float(SliceBuf::new(out)));
        }
        self.map(exponents, |arena, e| arena.pow(Value::Int(10), e))
    }

    /// `tabulate(shape, f)` (`SPEC.md` §4.3, Architecture §6.3):
    /// Single-pass pre-allocated N-D / 1D generator passing 1-based coordinates `&[i64]` to `f`.
    /// Optimistically fills unboxed `i64`/`f64`, promoting on the fly to `TensorGeneric`/`Generic` if needed.
    pub fn tabulate<F>(&mut self, shape: &[usize], mut f: F) -> Result<Value, EvalError>
    where
        F: FnMut(&mut DagArena, &[i64]) -> Result<Value, EvalError>,
    {
        if shape.is_empty() {
            return Err(EvalError::DomainError(
                "`tabulate` shape must have rank >= 1",
            ));
        }
        let total = generated_len(shape)?;
        if total == 0 {
            return self.build_zero_dim_shape(shape);
        }

        let rank = shape.len();
        let mut coords = vec![1i64; rank];
        let mut acc = ElementsAcc::with_capacity(total);

        for _ in 0..total {
            let val = f(self, &coords)?;
            acc.push(val);

            for ax in (0..rank).rev() {
                coords[ax] += 1;
                if (coords[ax] as usize) <= shape[ax] {
                    break;
                }
                coords[ax] = 1;
            }
        }

        acc.finish_nd(self, shape)
    }

    /// Convenience 1D tabulation `tabulate_1d(n, |arena, i| ...)`.
    pub fn tabulate_1d<F>(&mut self, n: usize, mut f: F) -> Result<Value, EvalError>
    where
        F: FnMut(&mut DagArena, i64) -> Result<Value, EvalError>,
    {
        self.tabulate(&[n], |arena, coords| f(arena, coords[0]))
    }

    /// Callable (`Rule` / `List<Rule>`) `tabulate(n_or_shape, callable)` (`SPEC.md` §4.3):
    /// - `n_or_shape = Int(n)` -> invokes `callable(i)` for `i` in `1..=n`.
    /// - `n_or_shape = List([d_1, ..., d_k])` -> invokes `callable(i_1, ..., i_k)`.
    pub fn tabulate_callable(
        &mut self,
        n_or_shape: Value,
        callable: Value,
    ) -> Result<Value, EvalError> {
        match n_or_shape {
            Value::Int(n) => {
                if n < 0 {
                    return Err(EvalError::DomainError("`tabulate` length must be >= 0"));
                }
                self.tabulate_1d(n as usize, |arena, i| {
                    arena.call_callable(callable, &[Value::Int(i)], &[])
                })
            }
            Value::List(lid) => {
                let raw_dims = self.extract_1d_index_vec(lid)?;
                if raw_dims.is_empty() {
                    return Err(EvalError::DomainError(
                        "`tabulate` shape list must be non-empty",
                    ));
                }
                let mut shape = Vec::with_capacity(raw_dims.len());
                for d in raw_dims {
                    if d < 0 {
                        return Err(EvalError::DomainError(
                            "`tabulate` dimensions must be >= 0",
                        ));
                    }
                    shape.push(d as usize);
                }
                let mut arg_buf = vec![Value::Int(1); shape.len()];
                self.tabulate(&shape, |arena, coords| {
                    for (dst, &c) in arg_buf.iter_mut().zip(coords) {
                        *dst = Value::Int(c);
                    }
                    arena.call_callable(callable, &arg_buf, &[])
                })
            }
            _ => Err(EvalError::TypeError(
                "`tabulate` first argument must be an integer length or shape list",
            )),
        }
    }

    /// `fill(shape, val)` (`SPEC.md` §4.3, Architecture §6.3).
    pub fn fill(&mut self, shape: &[usize], val: Value) -> Result<Value, EvalError> {
        if shape.is_empty() {
            return Err(EvalError::DomainError("`fill` shape must have rank >= 1"));
        }
        let total = generated_len(shape)?;
        if total == 0 {
            return self.build_zero_dim_shape(shape);
        }
        if shape.len() == 1 {
            return match val {
                Value::Int(n) => Ok(self.alloc_dense_int(SliceBuf::new(vec![n; total]))),
                Value::Float(fl) => Ok(self.alloc_dense_float(SliceBuf::new(vec![fl.get(); total]))),
                Value::Rule(rid) => Ok(self.alloc_ruleset_slice(SliceBuf::new(vec![rid; total]))),
                other => Ok(self.make_list(vec![other; total])),
            };
        }
        match val {
            Value::Int(n) => Ok(self.alloc_tensor_int(StridedBuf::new_contiguous(
                vec![n; total],
                shape.to_vec(),
            ))),
            Value::Float(fl) => Ok(self.alloc_tensor_float(StridedBuf::new_contiguous(
                vec![fl.get(); total],
                shape.to_vec(),
            ))),
            Value::List(_) => {
                let flat_1d = self.alloc_generic_unpacked(SliceBuf::new(vec![val; total]));
                self.reshape_nested_cells(flat_1d, shape)
            }
            other => Ok(self.alloc_tensor_generic(StridedBuf::new_contiguous(
                vec![other; total],
                shape.to_vec(),
            ))),
        }
    }

    /// `zeros(shape)` (`SPEC.md` §4.3): exact `Int(0)` vector or packed tensor.
    pub fn zeros(&mut self, shape: &[usize]) -> Result<Value, EvalError> {
        self.fill(shape, Value::Int(0))
    }

    /// `ones(shape)` (`SPEC.md` §4.3): exact `Int(1)` vector or packed tensor.
    pub fn ones(&mut self, shape: &[usize]) -> Result<Value, EvalError> {
        self.fill(shape, Value::Int(1))
    }

    /// `eye(n)` (`SPEC.md` §4.3): `n x n` exact integer identity `TensorInt` (`0` off-diagonal, `1` diagonal).
    pub fn eye(&mut self, n: usize) -> Result<Value, EvalError> {
        if n == 0 {
            return Ok(self.make_list(Vec::new()));
        }
        let total = generated_len(&[n, n])?;
        let mut data = vec![0i64; total];
        for i in 0..n {
            data[i * n + i] = 1;
        }
        Ok(self.alloc_tensor_int(StridedBuf::new_contiguous(data, vec![n, n])))
    }

    /// `diag(v_or_mat, k)` (`SPEC.md` §4.3, Architecture §6.3):
    /// - 1D vector -> square `(n + |k|) x (n + |k|)` diagonal matrix (`TensorInt` or `TensorGeneric` with exact `0` off-diagonal).
    /// - 2D matrix -> 1D vector extracting the `k`-th diagonal.
    pub fn diag(&mut self, v_or_mat: Value, k: isize) -> Result<Value, EvalError> {
        let Value::List(lid) = v_or_mat else {
            return Err(EvalError::TypeError("`diag` requires a 1D vector or 2D matrix"));
        };

        let rank = self.lists[lid.0 as usize].buffer.rank();
        if rank == 2 {
            let shape = self.lists[lid.0 as usize].buffer.shape();
            let (rows, cols) = (shape[0], shape[1]);
            let (r_start, c_start) = if k >= 0 {
                (0usize, k as usize)
            } else {
                (k.unsigned_abs(), 0usize)
            };
            if r_start >= rows || c_start >= cols {
                return Ok(self.make_list(Vec::new()));
            }
            let len = (rows - r_start).min(cols - c_start);
            return match self.lists[lid.0 as usize].buffer.clone() {
                ListBuffer::TensorInt(tb) => {
                    let mut out = Vec::with_capacity(len);
                    for i in 0..len {
                        out.push(*tb.get_0based(&[r_start + i, c_start + i]));
                    }
                    Ok(self.alloc_dense_int(SliceBuf::new(out)))
                }
                ListBuffer::TensorFloat(tb) => {
                    let mut out = Vec::with_capacity(len);
                    for i in 0..len {
                        out.push(*tb.get_0based(&[r_start + i, c_start + i]));
                    }
                    Ok(self.alloc_dense_float(SliceBuf::new(out)))
                }
                ListBuffer::TensorGeneric(tb) => {
                    let mut acc = ElementsAcc::with_capacity(len);
                    for i in 0..len {
                        acc.push(*tb.get_0based(&[r_start + i, c_start + i]));
                    }
                    Ok(acc.finish_1d(self))
                }
                _ => unreachable!(),
            };
        }

        if rank > 2 {
            return Err(EvalError::TypeError(
                "`diag` requires a 1D vector or 2D matrix, found rank > 2 tensor",
            ));
        }

        // 1D `ListBuffer` -> 2D diagonal matrix:
        let n = self.lists[lid.0 as usize].buffer.len();
        if n == 0 {
            return Ok(self.make_list(Vec::new()));
        }
        let k_abs = k.unsigned_abs();
        let dim = n.checked_add(k_abs).ok_or(EvalError::IntegerOverflow)?;
        let total = generated_len(&[dim, dim])?;
        let (r_off, c_off) = if k >= 0 { (0usize, k_abs) } else { (k_abs, 0usize) };

        match self.lists[lid.0 as usize].buffer.clone() {
            ListBuffer::DenseInt(sb) => {
                let mut data = vec![0i64; total];
                for (i, &val) in sb.as_slice().iter().enumerate() {
                    data[(r_off + i) * dim + (c_off + i)] = val;
                }
                Ok(self.alloc_tensor_int(StridedBuf::new_contiguous(data, vec![dim, dim])))
            }
            ListBuffer::DenseFloat(sb) => {
                // Off-diagonal entries remain exact `Int(0)` (`SPEC.md` §4.4) unless `k == 0 && dim == 1`!
                if dim == 1 {
                    return Ok(self.alloc_tensor_float(StridedBuf::new_contiguous(
                        vec![sb.as_slice()[0]],
                        vec![1, 1],
                    )));
                }
                let mut data = vec![Value::Int(0); total];
                for (i, &val) in sb.as_slice().iter().enumerate() {
                    data[(r_off + i) * dim + (c_off + i)] = Value::float(val);
                }
                Ok(self.alloc_tensor_generic(StridedBuf::new_contiguous(data, vec![dim, dim])))
            }
            ListBuffer::Generic(sb) => {
                if sb.as_slice().iter().any(|v| matches!(v, Value::List(_))) {
                    return Err(EvalError::TypeError(
                        "`diag` expects a 1D scalar vector or rectangular 2D matrix",
                    ));
                }
                let mut data = vec![Value::Int(0); total];
                for (i, &val) in sb.as_slice().iter().enumerate() {
                    data[(r_off + i) * dim + (c_off + i)] = val;
                }
                Ok(self.alloc_tensor_generic(StridedBuf::new_contiguous(data, vec![dim, dim])))
            }
            ListBuffer::RuleSet(..) => Err(EvalError::TypeError(
                "`diag` cannot construct a matrix of rules",
            )),
            _ => unreachable!(),
        }
    }

    /// `sym_vec(prefix, n, domain)` (`SPEC.md` §4.3, Architecture §6.3):
    /// Generates `[x_1, ..., x_n]` of fresh lexical `SymId`s.
    pub fn sym_vec(&mut self, prefix: &str, n: usize, domain: Domain) -> Value {
        if n == 0 {
            return self.make_list(Vec::new());
        }
        let mut syms = Vec::with_capacity(n);
        for i in 1..=n {
            syms.push(self.decl_sym(format!("{prefix}_{i}"), domain));
        }
        self.alloc_generic_unpacked(SliceBuf::new(syms))
    }

    /// `sym_mat(prefix, [m, n], domain)` (`SPEC.md` §4.3, Architecture §6.3):
    /// Generates an `m x n` packed `TensorGeneric` of fresh lexical `SymId`s named `x_{i,j}`.
    pub fn sym_mat(
        &mut self,
        prefix: &str,
        shape: [usize; 2],
        domain: Domain,
    ) -> Result<Value, EvalError> {
        let [m, n] = shape;
        let total = generated_len(&shape)?;
        if total == 0 {
            return self.build_zero_dim_shape(&shape);
        }
        let mut syms = Vec::with_capacity(total);
        for i in 1..=m {
            for j in 1..=n {
                syms.push(self.decl_sym(format!("{prefix}_{{{i},{j}}}"), domain));
            }
        }
        Ok(self.alloc_tensor_generic(StridedBuf::new_contiguous(syms, vec![m, n])))
    }

    // --- Iterative & Higher-Order Combinators (`SPEC.md` §4.3, Architecture §6.3) ---

    /// `nest(x, n, f)`: applies `f` `n` times starting from `x`.
    pub fn nest<F>(&mut self, mut x: Value, n: usize, mut f: F) -> Result<Value, EvalError>
    where
        F: FnMut(&mut DagArena, Value) -> Result<Value, EvalError>,
    {
        for _ in 0..n {
            x = f(self, x)?;
        }
        Ok(x)
    }

    pub fn nest_callable(
        &mut self,
        callable: Value,
        x: Value,
        n: usize,
    ) -> Result<Value, EvalError> {
        self.nest(x, n, |arena, cur| arena.call_callable(callable, &[cur], &[]))
    }

    /// `nest_list(x, n, f)`: returns `[x, f(x), f(f(x)), ..., f^n(x)]` (length `n + 1`).
    pub fn nest_list<F>(&mut self, mut x: Value, n: usize, mut f: F) -> Result<Value, EvalError>
    where
        F: FnMut(&mut DagArena, Value) -> Result<Value, EvalError>,
    {
        let mut acc = ElementsAcc::with_capacity(check_list_len(n.saturating_add(1))?);
        acc.push(x);
        for _ in 0..n {
            x = f(self, x)?;
            acc.push(x);
        }
        Ok(acc.finish_1d(self))
    }

    pub fn nest_list_callable(
        &mut self,
        callable: Value,
        x: Value,
        n: usize,
    ) -> Result<Value, EvalError> {
        self.nest_list(x, n, |arena, cur| {
            arena.call_callable(callable, &[cur], &[])
        })
    }

    /// `nest_while(x, max_steps, f, cond)`: applies `x = f(x)` while `cond(x)` holds, up to `max_steps`.
    pub fn nest_while<F, C>(
        &mut self,
        mut x: Value,
        max_steps: usize,
        mut f: F,
        mut cond: C,
    ) -> Result<Value, EvalError>
    where
        F: FnMut(&mut DagArena, Value) -> Result<Value, EvalError>,
        C: FnMut(&mut DagArena, Value) -> Result<bool, EvalError>,
    {
        let mut steps = 0usize;
        while cond(self, x)? {
            if steps >= max_steps {
                return Err(EvalError::StepLimitExceeded { max_steps });
            }
            x = f(self, x)?;
            steps += 1;
        }
        Ok(x)
    }

    pub fn nest_while_callable(
        &mut self,
        callable: Value,
        x: Value,
        cond_callable: Value,
        max_steps: usize,
    ) -> Result<Value, EvalError> {
        self.nest_while(
            x,
            max_steps,
            |arena, cur| arena.call_callable(callable, &[cur], &[]),
            |arena, cur| match arena.call_callable(cond_callable, &[cur], &[])? {
                Value::Bool(b) => Ok(b),
                Value::Sym(_) | Value::Expr(_) => Err(EvalError::SymbolicConditionInConcreteBranch),
                _ => Err(EvalError::TypeError(
                    "`nest_while` condition must evaluate to a concrete `Bool`",
                )),
            },
        )
    }

    /// `zip(seqs)` (`SPEC.md` §4.3): zips 1D `List`s and/or `Str`s up to minimum length (auto-packing rectangular tuples!).
    pub fn zip(&mut self, lists: &[Value]) -> Result<Value, EvalError> {
        if lists.is_empty() {
            return Ok(self.make_list(Vec::new()));
        }
        let mut min_len = usize::MAX;
        for &lv in lists {
            let l = match lv {
                Value::List(lid) => self.lists[lid.0 as usize].buffer.len(),
                Value::Str(sid) => self.str_char_len(sid),
                _ => {
                    return Err(EvalError::TypeError(
                        "`zip` arguments must all be `List`s or `Str`s",
                    ))
                }
            };
            min_len = min_len.min(l);
        }
        if min_len == 0 {
            return Ok(self.make_list(Vec::new()));
        }
        let seqs = lists.to_vec();
        let k = seqs.len();
        self.tabulate(&[min_len, k], |arena, coords| {
            let row0 = (coords[0] as usize) - 1;
            let col0 = (coords[1] as usize) - 1;
            match seqs[col0] {
                Value::List(lid) => Ok(arena.list_elem_0based(lid, row0)),
                Value::Str(sid) => Ok(arena.intern_str_char_slice(sid, row0, 1)),
                _ => unreachable!(),
            }
        })
    }

    /// `zip_with(a, b, f)` (`SPEC.md` §4.3): combines two `List`/`Str` sequences elementwise in a single pre-allocated pass.
    pub fn zip_with<F>(&mut self, a: Value, b: Value, mut f: F) -> Result<Value, EvalError>
    where
        F: FnMut(&mut DagArena, Value, Value) -> Result<Value, EvalError>,
    {
        let len_a = match a {
            Value::List(la) => self.lists[la.0 as usize].buffer.len(),
            Value::Str(sa) => self.str_char_len(sa),
            _ => {
                return Err(EvalError::TypeError(
                    "`zip_with` expects `List` or `Str` sequences",
                ))
            }
        };
        let len_b = match b {
            Value::List(lb) => self.lists[lb.0 as usize].buffer.len(),
            Value::Str(sb) => self.str_char_len(sb),
            _ => {
                return Err(EvalError::TypeError(
                    "`zip_with` expects `List` or `Str` sequences",
                ))
            }
        };
        let n = len_a.min(len_b);
        let mut acc = ElementsAcc::with_capacity(n);
        for i in 0..n {
            let va = match a {
                Value::List(la) => self.list_elem_0based(la, i),
                Value::Str(sa) => self.intern_str_char_slice(sa, i, 1),
                _ => unreachable!(),
            };
            let vb = match b {
                Value::List(lb) => self.list_elem_0based(lb, i),
                Value::Str(sb) => self.intern_str_char_slice(sb, i, 1),
                _ => unreachable!(),
            };
            acc.push(f(self, va, vb)?);
        }
        Ok(acc.finish_1d(self))
    }

    pub fn zip_with_callable(
        &mut self,
        a: Value,
        b: Value,
        callable: Value,
    ) -> Result<Value, EvalError> {
        self.zip_with(a, b, |arena, va, vb| {
            arena.call_callable(callable, &[va, vb], &[])
        })
    }

    /// `outer(a, b, f)` (`SPEC.md` §4.3): generalized outer product producing an `m x n` packed tensor/list.
    pub fn outer<F>(&mut self, a: Value, b: Value, mut f: F) -> Result<Value, EvalError>
    where
        F: FnMut(&mut DagArena, Value, Value) -> Result<Value, EvalError>,
    {
        let (Value::List(la), Value::List(lb)) = (a, b) else {
            return Err(EvalError::TypeError("`outer` expects two `List`s"));
        };
        let m = self.lists[la.0 as usize].buffer.len();
        let n = self.lists[lb.0 as usize].buffer.len();
        if m == 0 || n == 0 {
            return self.build_zero_dim_shape(&[m, n]);
        }
        let a_elems = self.list_children_values(la);
        let b_elems = self.list_children_values(lb);
        self.tabulate(&[m, n], |arena, coords| {
            let va = a_elems[(coords[0] as usize) - 1];
            let vb = b_elems[(coords[1] as usize) - 1];
            f(arena, va, vb)
        })
    }

    pub fn outer_callable(
        &mut self,
        a: Value,
        b: Value,
        callable: Value,
    ) -> Result<Value, EvalError> {
        self.outer(a, b, |arena, va, vb| {
            arena.call_callable(callable, &[va, vb], &[])
        })
    }

    /// `map(seq, f)` (`SPEC.md` §4.3): maps `f` across top-level `List` elements/rows or `Str` characters, returning a `List`.
    pub fn map<F>(&mut self, list: Value, mut f: F) -> Result<Value, EvalError>
    where
        F: FnMut(&mut DagArena, Value) -> Result<Value, EvalError>,
    {
        match list {
            Value::List(lid) => {
                let n = self.lists[lid.0 as usize].buffer.len();
                let mut acc = ElementsAcc::with_capacity(n);
                for i in 0..n {
                    let elem = self.list_elem_0based(lid, i);
                    acc.push(f(self, elem)?);
                }
                Ok(acc.finish_1d(self))
            }
            Value::Str(sid) => {
                let n = self.str_char_len(sid);
                let mut acc = ElementsAcc::with_capacity(n);
                for i in 0..n {
                    let ch = self.intern_str_char_slice(sid, i, 1);
                    acc.push(f(self, ch)?);
                }
                Ok(acc.finish_1d(self))
            }
            _ => Err(EvalError::TypeError("`map` requires a `List` or `Str`")),
        }
    }

    pub fn map_callable(&mut self, list: Value, callable: Value) -> Result<Value, EvalError> {
        self.map(list, |arena, elem| {
            arena.call_callable(callable, &[elem], &[])
        })
    }

    /// `map_elements(list_or_tensor, f)` (`SPEC.md` §4.3, Architecture §6.3):
    /// Maps `f` over leaf scalar elements across arbitrary nesting/rank, running flat slice loops on `Tensor*`!
    pub fn map_elements<F>(&mut self, val: Value, mut f: F) -> Result<Value, EvalError>
    where
        F: FnMut(&mut DagArena, Value) -> Result<Value, EvalError>,
    {
        self.map_elements_rec(val, &mut f)
    }

    fn map_elements_rec<F>(&mut self, val: Value, f: &mut F) -> Result<Value, EvalError>
    where
        F: FnMut(&mut DagArena, Value) -> Result<Value, EvalError>,
    {
        let Value::List(lid) = val else {
            return f(self, val);
        };

        match self.lists[lid.0 as usize].buffer.clone() {
            ListBuffer::DenseInt(sb) => {
                let mut acc = ElementsAcc::with_capacity(sb.len);
                for &x in sb.as_slice() {
                    acc.push(f(self, Value::Int(x))?);
                }
                Ok(acc.finish_1d(self))
            }
            ListBuffer::DenseFloat(sb) => {
                let mut acc = ElementsAcc::with_capacity(sb.len);
                for &x in sb.as_slice() {
                    acc.push(f(self, Value::float(x))?);
                }
                Ok(acc.finish_1d(self))
            }
            ListBuffer::TensorInt(tb) => {
                let n = tb.numel();
                let shape = tb.shape.clone();
                let mut acc = ElementsAcc::with_capacity(n);
                if tb.is_contiguous() {
                    for &x in &tb.data[tb.offset..tb.offset + n] {
                        acc.push(f(self, Value::Int(x))?);
                    }
                } else {
                    let flat = tb.to_contiguous_vec();
                    for x in flat {
                        acc.push(f(self, Value::Int(x))?);
                    }
                }
                acc.finish_nd(self, &shape)
            }
            ListBuffer::TensorFloat(tb) => {
                let n = tb.numel();
                let shape = tb.shape.clone();
                let mut acc = ElementsAcc::with_capacity(n);
                if tb.is_contiguous() {
                    for &x in &tb.data[tb.offset..tb.offset + n] {
                        acc.push(f(self, Value::float(x))?);
                    }
                } else {
                    let flat = tb.to_contiguous_vec();
                    for x in flat {
                        acc.push(f(self, Value::float(x))?);
                    }
                }
                acc.finish_nd(self, &shape)
            }
            ListBuffer::TensorGeneric(tb) => {
                let n = tb.numel();
                let shape = tb.shape.clone();
                let mut acc = ElementsAcc::with_capacity(n);
                let flat = tb.to_contiguous_vec();
                for elem in flat {
                    acc.push(self.map_elements_rec(elem, f)?);
                }
                acc.finish_nd(self, &shape)
            }
            ListBuffer::RuleSet(sb, _) => {
                let mut acc = ElementsAcc::with_capacity(sb.len);
                for &rid in sb.as_slice() {
                    acc.push(f(self, Value::Rule(rid))?);
                }
                Ok(acc.finish_1d(self))
            }
            ListBuffer::Generic(sb) => {
                let items = sb.as_slice().to_vec();
                let mut acc = ElementsAcc::with_capacity(items.len());
                for elem in items {
                    acc.push(self.map_elements_rec(elem, f)?);
                }
                Ok(acc.finish_1d(self))
            }
        }
    }

    pub fn map_elements_callable(
        &mut self,
        val: Value,
        callable: Value,
    ) -> Result<Value, EvalError> {
        self.map_elements(val, |arena, leaf| {
            arena.call_callable(callable, &[leaf], &[])
        })
    }

    /// `filter(seq, pred)` (`SPEC.md` §4.3): filters `List -> List` or `Str -> Str`.
    pub fn filter<P>(&mut self, list: Value, mut pred: P) -> Result<Value, EvalError>
    where
        P: FnMut(&mut DagArena, Value) -> Result<bool, EvalError>,
    {
        match list {
            Value::List(lid) => {
                let n = self.lists[lid.0 as usize].buffer.len();
                let mut acc = ElementsAcc::with_capacity(n);
                for i in 0..n {
                    let elem = self.list_elem_0based(lid, i);
                    if pred(self, elem)? {
                        acc.push(elem);
                    }
                }
                Ok(acc.finish_1d(self))
            }
            Value::Str(sid) => {
                let n = self.str_char_len(sid);
                let mut kept = String::with_capacity(self.strings[sid.0 as usize].key.byte_len);
                for i in 0..n {
                    let ch_val = self.intern_str_char_slice(sid, i, 1);
                    if pred(self, ch_val)? {
                        let Value::Str(csid) = ch_val else {
                            unreachable!()
                        };
                        kept.push_str(self.resolve_str(csid));
                    }
                }
                Ok(self.intern_str(&kept))
            }
            _ => Err(EvalError::TypeError("`filter` requires a `List` or `Str`")),
        }
    }

    pub fn filter_callable(&mut self, list: Value, callable: Value) -> Result<Value, EvalError> {
        self.filter(list, |arena, elem| {
            match arena.call_callable(callable, &[elem], &[])? {
                Value::Bool(b) => Ok(b),
                Value::Sym(_) | Value::Expr(_) => Err(EvalError::SymbolicConditionInConcreteBranch),
                _ => Err(EvalError::TypeError(
                    "`filter` predicate must evaluate to a concrete `Bool`",
                )),
            }
        })
    }

    /// `fold(seq, init, f)` (`SPEC.md` §4.3): left fold over `List` or `Str`.
    pub fn fold<F>(&mut self, list: Value, mut acc: Value, mut f: F) -> Result<Value, EvalError>
    where
        F: FnMut(&mut DagArena, Value, Value) -> Result<Value, EvalError>,
    {
        match list {
            Value::List(lid) => {
                let n = self.lists[lid.0 as usize].buffer.len();
                for i in 0..n {
                    let elem = self.list_elem_0based(lid, i);
                    acc = f(self, acc, elem)?;
                }
                Ok(acc)
            }
            Value::Str(sid) => {
                let n = self.str_char_len(sid);
                for i in 0..n {
                    let elem = self.intern_str_char_slice(sid, i, 1);
                    acc = f(self, acc, elem)?;
                }
                Ok(acc)
            }
            _ => Err(EvalError::TypeError("`fold` requires a `List` or `Str`")),
        }
    }

    pub fn fold_callable(
        &mut self,
        list: Value,
        init: Value,
        callable: Value,
    ) -> Result<Value, EvalError> {
        self.fold(list, init, |arena, acc, elem| {
            arena.call_callable(callable, &[acc, elem], &[])
        })
    }

    /// `scan(seq, init, f)` (`SPEC.md` §4.3): prefix scan over `List` or `Str` returning `[acc_1, acc_2, ..., acc_n]`.
    pub fn scan<F>(&mut self, list: Value, mut state: Value, mut f: F) -> Result<Value, EvalError>
    where
        F: FnMut(&mut DagArena, Value, Value) -> Result<Value, EvalError>,
    {
        match list {
            Value::List(lid) => {
                let n = self.lists[lid.0 as usize].buffer.len();
                let mut out = ElementsAcc::with_capacity(n);
                for i in 0..n {
                    let elem = self.list_elem_0based(lid, i);
                    state = f(self, state, elem)?;
                    out.push(state);
                }
                Ok(out.finish_1d(self))
            }
            Value::Str(sid) => {
                let n = self.str_char_len(sid);
                let mut out = ElementsAcc::with_capacity(n);
                for i in 0..n {
                    let elem = self.intern_str_char_slice(sid, i, 1);
                    state = f(self, state, elem)?;
                    out.push(state);
                }
                Ok(out.finish_1d(self))
            }
            _ => Err(EvalError::TypeError("`scan` requires a `List` or `Str`")),
        }
    }

    pub fn scan_callable(
        &mut self,
        list: Value,
        init: Value,
        callable: Value,
    ) -> Result<Value, EvalError> {
        self.scan(list, init, |arena, state, elem| {
            arena.call_callable(callable, &[state, elem], &[])
        })
    }

    // --- Unified `List` & `Str` Sequence Operations & Same-Head `join` (`SPEC.md` §4.3) ---

    /// `first(seq)` -> `seq[1]` on `List` or `Str`.
    pub fn seq_first(&mut self, seq: Value) -> Result<Value, EvalError> {
        match seq {
            Value::List(lid) => self.list_get_1based(lid, 1),
            Value::Str(sid) => self.str_get_1based(sid, 1),
            _ => Err(EvalError::TypeError("`first` requires a `List` or `Str`")),
        }
    }

    /// `last(seq)` -> `seq[end]` on `List` or `Str`.
    pub fn seq_last(&mut self, seq: Value) -> Result<Value, EvalError> {
        match seq {
            Value::List(lid) => {
                let len = self.lists[lid.0 as usize].buffer.len();
                if len == 0 {
                    return Err(EvalError::OneBasedIndexOutOfBounds { index: 1, len: 0 });
                }
                self.list_get_1based(lid, len as i64)
            }
            Value::Str(sid) => {
                let len = self.str_char_len(sid);
                if len == 0 {
                    return Err(EvalError::OneBasedIndexOutOfBounds { index: 1, len: 0 });
                }
                self.str_get_1based(sid, len as i64)
            }
            _ => Err(EvalError::TypeError("`last` requires a `List` or `Str`")),
        }
    }

    /// `rest(seq)` -> zero-copy `seq[2..end]` on non-empty `List` or `Str`.
    pub fn seq_rest(&mut self, seq: Value) -> Result<Value, EvalError> {
        match seq {
            Value::List(lid) => {
                let len = self.lists[lid.0 as usize].buffer.len();
                if len == 0 {
                    return Err(EvalError::OneBasedIndexOutOfBounds { index: 1, len: 0 });
                }
                self.list_slice_1based_zero_copy(lid, 2, len as i64)
            }
            Value::Str(sid) => {
                let len = self.str_char_len(sid);
                if len == 0 {
                    return Err(EvalError::OneBasedIndexOutOfBounds { index: 1, len: 0 });
                }
                self.str_slice_1based_zero_copy(sid, 2, len as i64)
            }
            _ => Err(EvalError::TypeError("`rest` requires a `List` or `Str`")),
        }
    }

    /// `take(seq, n)`: zero-copy prefix (`n >= 0`) or suffix (`n < 0`) of length `|n|` on `List` or `Str`.
    pub fn seq_take(&mut self, seq: Value, n: i64) -> Result<Value, EvalError> {
        let k = usize::try_from(n.unsigned_abs()).map_err(|_| EvalError::IntegerOverflow)?;
        match seq {
            Value::List(lid) => {
                let len = self.lists[lid.0 as usize].buffer.len();
                if k > len {
                    return Err(EvalError::OneBasedIndexOutOfBounds { index: n, len });
                }
                if n >= 0 {
                    self.list_slice_1based_zero_copy(lid, 1, k as i64)
                } else {
                    self.list_slice_1based_zero_copy(lid, ((len - k) + 1) as i64, len as i64)
                }
            }
            Value::Str(sid) => {
                let len = self.str_char_len(sid);
                if k > len {
                    return Err(EvalError::OneBasedIndexOutOfBounds { index: n, len });
                }
                let start0 = if n >= 0 { 0 } else { len - k };
                Ok(self.intern_str_char_slice(sid, start0, k))
            }
            _ => Err(EvalError::TypeError("`take` requires a `List` or `Str`")),
        }
    }

    /// `drop(seq, n)`: zero-copy slice dropping first `n` (`n >= 0`) or last `|n|` (`n < 0`) items on `List` or `Str`.
    pub fn seq_drop(&mut self, seq: Value, n: i64) -> Result<Value, EvalError> {
        let k = usize::try_from(n.unsigned_abs()).map_err(|_| EvalError::IntegerOverflow)?;
        match seq {
            Value::List(lid) => {
                let len = self.lists[lid.0 as usize].buffer.len();
                if k > len {
                    return Err(EvalError::OneBasedIndexOutOfBounds { index: n, len });
                }
                if n >= 0 {
                    self.list_slice_1based_zero_copy(lid, (k + 1) as i64, len as i64)
                } else {
                    self.list_slice_1based_zero_copy(lid, 1, (len - k) as i64)
                }
            }
            Value::Str(sid) => {
                let len = self.str_char_len(sid);
                if k > len {
                    return Err(EvalError::OneBasedIndexOutOfBounds { index: n, len });
                }
                let start0 = if n >= 0 { k } else { 0 };
                Ok(self.intern_str_char_slice(sid, start0, len - k))
            }
            _ => Err(EvalError::TypeError("`drop` requires a `List` or `Str`")),
        }
    }

    /// `reverse(seq)`: reverses top-level `List` elements (zero-copy negative-stride view on `Tensor*`) or `Str` characters.
    pub fn seq_reverse(&mut self, seq: Value) -> Result<Value, EvalError> {
        match seq {
            Value::List(lid) => {
                let len = self.lists[lid.0 as usize].buffer.len();
                if len <= 1 {
                    return Ok(seq);
                }
                self.slice_nd(
                    seq,
                    &[IndexSpec::SteppedRange {
                        start: len as i64,
                        end: 1,
                        step: -1,
                    }],
                )
            }
            Value::Str(sid) => {
                if self.str_char_len(sid) <= 1 {
                    return Ok(seq);
                }
                if self.strings[sid.0 as usize].is_ascii() {
                    let mut bytes = self.strings[sid.0 as usize].as_str().as_bytes().to_vec();
                    bytes.reverse();
                    let s = std::str::from_utf8(&bytes).expect("ASCII bytes are valid UTF-8");
                    Ok(self.intern_str(s))
                } else {
                    let rev: String = self.strings[sid.0 as usize].as_str().chars().rev().collect();
                    Ok(self.intern_str(&rev))
                }
            }
            _ => Err(EvalError::TypeError("`reverse` requires a `List` or `Str`")),
        }
    }

    /// Same-head `join` (`SPEC.md` §4.3 — strictly no automatic string coercion):
    /// Joins `items` sharing the exact same head (`Str`, `List`, or `Expr(h)`), optionally interspersing `sep` of that same head.
    pub fn seq_join(
        &mut self,
        items: &[Value],
        sep_opt: Option<Value>,
    ) -> Result<Value, EvalError> {
        #[derive(Copy, Clone, Eq, PartialEq)]
        enum JoinKind {
            Str,
            List,
            Expr(HeadId),
        }

        let classify = |arena: &DagArena, v: Value| -> Result<JoinKind, EvalError> {
            match v {
                Value::Str(_) => Ok(JoinKind::Str),
                Value::List(_) => Ok(JoinKind::List),
                Value::Expr(eid) => {
                    if !arena.kwargs_of(eid).is_empty() {
                        return Err(EvalError::DomainError(
                            "`join` on `Expr` nodes requires positional-only expressions",
                        ));
                    }
                    Ok(JoinKind::Expr(arena.node(eid).head))
                }
                _ => Err(EvalError::TypeError(
                    "`join` expects `Str`, `List`, or `Expr` items with the same head (no automatic coercion; use `map(_, to_str)` first)",
                )),
            }
        };

        let Some(anchor) = items.first().copied().or(sep_opt) else {
            return Err(EvalError::DomainError(
                "`join` on an empty list requires `sep` to disambiguate output type (e.g. `sep: \"\"` or `sep: []`)",
            ));
        };
        let target_kind = classify(self, anchor)?;
        for &it in items {
            if classify(self, it)? != target_kind {
                return Err(EvalError::TypeError(
                    "all items passed to `join` must share the exact same head/type",
                ));
            }
        }
        if let Some(sep) = sep_opt {
            if classify(self, sep)? != target_kind {
                return Err(EvalError::TypeError(
                    "`join` `sep` must have the exact same head/type as the joined items",
                ));
            }
        }

        match target_kind {
            JoinKind::Str => {
                if items.is_empty() {
                    return Ok(self.intern_str(""));
                }
                if items.len() == 1 {
                    return Ok(items[0]);
                }
                let sep_sid_opt = sep_opt.map(|v| match v {
                    Value::Str(s) => s,
                    _ => unreachable!(),
                });
                let sep_b_len = sep_sid_opt
                    .map(|s| self.strings[s.0 as usize].key.byte_len)
                    .unwrap_or(0);
                let mut total_bytes = sep_b_len.saturating_mul(items.len() - 1);
                for &it in items {
                    let Value::Str(sid) = it else { unreachable!() };
                    total_bytes = total_bytes
                        .checked_add(self.strings[sid.0 as usize].key.byte_len)
                        .ok_or(EvalError::IntegerOverflow)?;
                }
                let mut buf = String::with_capacity(check_list_len(total_bytes)?);
                for (i, &it) in items.iter().enumerate() {
                    if i > 0 {
                        if let Some(ssid) = sep_sid_opt {
                            buf.push_str(self.strings[ssid.0 as usize].as_str());
                        }
                    }
                    let Value::Str(sid) = it else { unreachable!() };
                    buf.push_str(self.strings[sid.0 as usize].as_str());
                }
                Ok(self.intern_str(&buf))
            }
            JoinKind::List => {
                if items.is_empty() {
                    return Ok(self.make_list(Vec::new()));
                }
                if items.len() == 1 {
                    return Ok(items[0]);
                }
                let sep_lid_opt = sep_opt.map(|v| match v {
                    Value::List(l) => l,
                    _ => unreachable!(),
                });
                let sep_elems = sep_lid_opt
                    .map(|l| self.list_children_values(l))
                    .unwrap_or_default();
                let mut total_len = sep_elems.len().saturating_mul(items.len() - 1);
                for &it in items {
                    let Value::List(lid) = it else { unreachable!() };
                    total_len = total_len
                        .checked_add(self.lists[lid.0 as usize].buffer.len())
                        .ok_or(EvalError::IntegerOverflow)?;
                }
                let mut acc = ElementsAcc::with_capacity(check_list_len(total_len)?);
                for (i, &it) in items.iter().enumerate() {
                    if i > 0 {
                        for &se in &sep_elems {
                            acc.push(se);
                        }
                    }
                    let Value::List(lid) = it else { unreachable!() };
                    let n = self.lists[lid.0 as usize].buffer.len();
                    for j in 0..n {
                        acc.push(self.list_elem_0based(lid, j));
                    }
                }
                Ok(acc.finish_1d(self))
            }
            JoinKind::Expr(head) => {
                if items.is_empty() {
                    return self.app(head, Vec::new());
                }
                let sep_args: Vec<Value> = sep_opt
                    .map(|v| match v {
                        Value::Expr(eid) => self.args_of(eid).to_vec(),
                        _ => unreachable!(),
                    })
                    .unwrap_or_default();
                let mut joined_args = Vec::new();
                for (i, &it) in items.iter().enumerate() {
                    if i > 0 && !sep_args.is_empty() {
                        joined_args.extend_from_slice(&sep_args);
                    }
                    let Value::Expr(eid) = it else { unreachable!() };
                    joined_args.extend_from_slice(self.args_of(eid));
                }
                self.app(head, joined_args)
            }
        }
    }

    /// `pad_left` / `pad_right` across `Str` (default `pad: " "`) and `List` (explicit `pad` element).
    pub fn seq_pad(
        &mut self,
        seq: Value,
        width: usize,
        pad_opt: Option<Value>,
        left: bool,
    ) -> Result<Value, EvalError> {
        check_list_len(width)?;
        match seq {
            Value::Str(sid) => {
                let pad_char_str = match pad_opt {
                    None => " ".to_string(),
                    Some(Value::Str(psid)) => {
                        if self.str_char_len(psid) != 1 {
                            return Err(EvalError::DomainError(
                                "string `pad` must be a single-character `Str`",
                            ));
                        }
                        self.resolve_str(psid).to_string()
                    }
                    Some(_) => {
                        return Err(EvalError::TypeError("string `pad` must be a `Str`"));
                    }
                };
                let cur_len = self.str_char_len(sid);
                if cur_len >= width {
                    return Ok(seq);
                }
                let diff = width - cur_len;
                let orig_b_len = self.strings[sid.0 as usize].key.byte_len;
                let total_b = diff
                    .checked_mul(pad_char_str.len())
                    .and_then(|p| p.checked_add(orig_b_len))
                    .ok_or(EvalError::IntegerOverflow)?;
                let mut out = String::with_capacity(total_b);
                if left {
                    for _ in 0..diff {
                        out.push_str(&pad_char_str);
                    }
                    out.push_str(self.strings[sid.0 as usize].as_str());
                } else {
                    out.push_str(self.strings[sid.0 as usize].as_str());
                    for _ in 0..diff {
                        out.push_str(&pad_char_str);
                    }
                }
                Ok(self.intern_str(&out))
            }
            Value::List(lid) => {
                let Some(pad_elem) = pad_opt else {
                    return Err(EvalError::DomainError(
                        "`pad_left` / `pad_right` on a `List` requires a `pad` element",
                    ));
                };
                let cur_len = self.lists[lid.0 as usize].buffer.len();
                if cur_len >= width {
                    return Ok(seq);
                }
                let diff = width - cur_len;
                let mut acc = ElementsAcc::with_capacity(width);
                if left {
                    for _ in 0..diff {
                        acc.push(pad_elem);
                    }
                    for i in 0..cur_len {
                        acc.push(self.list_elem_0based(lid, i));
                    }
                } else {
                    for i in 0..cur_len {
                        acc.push(self.list_elem_0based(lid, i));
                    }
                    for _ in 0..diff {
                        acc.push(pad_elem);
                    }
                }
                Ok(acc.finish_1d(self))
            }
            _ => Err(EvalError::TypeError(
                "`pad_left` / `pad_right` requires a `List` or `Str`",
            )),
        }
    }

    /// `split(seq, sep?)`: splits `Str` (zero-copy `Arc<str>` windows; whitespace when `sep` omitted)
    /// or `List` (zero-copy `SliceBuf` windows at elements `== sep`).
    pub fn seq_split(
        &mut self,
        seq: Value,
        sep_opt: Option<Value>,
    ) -> Result<Value, EvalError> {
        match seq {
            Value::Str(sid) => match sep_opt {
                None => {
                    let ranges: Vec<(usize, usize)> = {
                        let full = self.strings[sid.0 as usize].as_str();
                        let base = full.as_ptr() as usize;
                        full.split_whitespace()
                            .map(|part| {
                                let off = (part.as_ptr() as usize) - base;
                                (off, off + part.len())
                            })
                            .collect()
                    };
                    let mut out = Vec::with_capacity(ranges.len());
                    for (b0, b1) in ranges {
                        out.push(self.intern_str_byte_slice(sid, b0, b1));
                    }
                    Ok(self.make_list(out))
                }
                Some(Value::Str(sep_sid)) => {
                    if self.str_char_len(sep_sid) == 0 {
                        return Err(EvalError::DomainError(
                            "`split` separator string must be non-empty (use `chars(s)` to split into characters)",
                        ));
                    }
                    let ranges: Vec<(usize, usize)> = {
                        let full = self.strings[sid.0 as usize].as_str();
                        let sep = self.strings[sep_sid.0 as usize].as_str();
                        let sep_len = sep.len();
                        let mut v = Vec::new();
                        let mut last = 0usize;
                        for (idx, _) in full.match_indices(sep) {
                            v.push((last, idx));
                            last = idx + sep_len;
                        }
                        v.push((last, full.len()));
                        v
                    };
                    let mut out = Vec::with_capacity(ranges.len());
                    for (b0, b1) in ranges {
                        out.push(self.intern_str_byte_slice(sid, b0, b1));
                    }
                    Ok(self.make_list(out))
                }
                Some(_) => Err(EvalError::TypeError(
                    "`split` separator on `Str` must be a `Str`",
                )),
            },
            Value::List(lid) => {
                let Some(delim) = sep_opt else {
                    return Err(EvalError::ArityMismatch {
                        callable: "split".to_string(),
                        expected_min: 2,
                        expected_max: Some(2),
                        found: 1,
                    });
                };
                let len = self.lists[lid.0 as usize].buffer.len();
                let mut parts = Vec::new();
                let mut seg_start_1based = 1i64;
                for idx0 in 0..len {
                    let elem = self.list_elem_0based(lid, idx0);
                    if self.logical_eq(elem, delim) {
                        let seg_end_1based = idx0 as i64;
                        parts.push(self.list_slice_1based_zero_copy(
                            lid,
                            seg_start_1based,
                            seg_end_1based,
                        )?);
                        seg_start_1based = (idx0 as i64) + 2;
                    }
                }
                parts.push(self.list_slice_1based_zero_copy(
                    lid,
                    seg_start_1based,
                    len as i64,
                )?);
                Ok(self.make_list(parts))
            }
            _ => Err(EvalError::TypeError("`split` requires a `List` or `Str`")),
        }
    }

    /// `to_str(x)`: identity on `Value::Str`, `format_value` on all other values.
    pub fn value_to_str(&mut self, val: Value) -> Result<Value, EvalError> {
        if matches!(val, Value::Str(_)) {
            Ok(val)
        } else {
            let formatted = self.try_format_value(val)?;
            Ok(self.intern_str(&formatted))
        }
    }

    /// `chars(s)`: splits `Str` into a `List` of length-1 `Str`s.
    pub fn str_chars(&mut self, val: Value) -> Result<Value, EvalError> {
        let Value::Str(sid) = val else {
            return Err(EvalError::TypeError("`chars` requires a `Str`"));
        };
        let n = self.str_char_len(sid);
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            out.push(self.intern_str_char_slice(sid, i, 1));
        }
        Ok(self.make_list(out))
    }

    /// `bytes(s)`: extracts UTF-8 bytes (`0..=255`) of `Str` into a `DenseInt` list.
    pub fn str_bytes(&mut self, val: Value) -> Result<Value, EvalError> {
        let Value::Str(sid) = val else {
            return Err(EvalError::TypeError("`bytes` requires a `Str`"));
        };
        let bytes: Vec<i64> = self.strings[sid.0 as usize]
            .as_str()
            .bytes()
            .map(i64::from)
            .collect();
        if bytes.is_empty() {
            Ok(self.make_list(Vec::new()))
        } else {
            Ok(self.alloc_dense_int(SliceBuf::new(bytes)))
        }
    }

    /// `from_bytes(xs)`: validates UTF-8 bytes (`0..=255`) from a 1D integer list into `Str`.
    pub fn str_from_bytes(&mut self, val: Value) -> Result<Value, EvalError> {
        let Value::List(lid) = val else {
            return Err(EvalError::TypeError(
                "`from_bytes` requires a 1D integer `List`",
            ));
        };
        if self.lists[lid.0 as usize].buffer.is_tensor() {
            return Err(EvalError::TypeError(
                "`from_bytes` requires a 1D integer `List`",
            ));
        }
        let n = self.lists[lid.0 as usize].buffer.len();
        let mut raw = Vec::with_capacity(n);
        match &self.lists[lid.0 as usize].buffer {
            ListBuffer::DenseInt(sb) => {
                for &b in sb.as_slice() {
                    let u = u8::try_from(b).map_err(|_| {
                        EvalError::DomainError("`from_bytes` byte values must be in `0..=255`")
                    })?;
                    raw.push(u);
                }
            }
            ListBuffer::Generic(sb) => {
                for &v in sb.as_slice() {
                    match v {
                        Value::Int(b) => {
                            let u = u8::try_from(b).map_err(|_| {
                                EvalError::DomainError(
                                    "`from_bytes` byte values must be in `0..=255`",
                                )
                            })?;
                            raw.push(u);
                        }
                        Value::BigInt(_) => {
                            return Err(EvalError::DomainError(
                                "`from_bytes` byte values must be in `0..=255`",
                            ));
                        }
                        _ => {
                            return Err(EvalError::TypeError(
                                "`from_bytes` list elements must be exact integers",
                            ));
                        }
                    }
                }
            }
            _ => {
                return Err(EvalError::TypeError(
                    "`from_bytes` list elements must be exact integers",
                ));
            }
        }
        let valid = std::str::from_utf8(&raw)
            .map_err(|_| EvalError::DomainError("`from_bytes` byte sequence is not valid UTF-8"))?;
        Ok(self.intern_str(valid))
    }

    /// `trim(s)`: zero-copy substring slice removing leading and trailing Unicode whitespace.
    pub fn str_trim(&mut self, val: Value) -> Result<Value, EvalError> {
        let Value::Str(sid) = val else {
            return Err(EvalError::TypeError("`trim` requires a `Str`"));
        };
        let (b0, b1) = {
            let full = self.strings[sid.0 as usize].as_str();
            let trimmed = full.trim();
            if trimmed.is_empty() {
                (0, 0)
            } else {
                let off = (trimmed.as_ptr() as usize) - (full.as_ptr() as usize);
                (off, off + trimmed.len())
            }
        };
        Ok(self.intern_str_byte_slice(sid, b0, b1))
    }

    /// `collect(expr_or_list, rule)` (`SPEC.md` §4.3, Architecture §6.3):
    /// `ExprId`-memoized DAG postorder extraction so deeply shared DAGs never cause exponential blowup!
    pub fn collect(&mut self, root: Value, rules: Value) -> Result<Value, EvalError> {
        let rs = match rules {
            Value::Rule(rid) => Arc::new(CompiledRuleSet::from_rule_ids(&self.rules, vec![rid])),
            Value::List(lid) => match self.list_ruleset(lid) {
                Some(rs) => rs,
                None if self.lists[lid.0 as usize].buffer.is_empty() => {
                    return Ok(self.make_list(Vec::new()));
                }
                None => return Err(EvalError::NotCallable),
            },
            _ => return Err(EvalError::NotCallable),
        };

        let mut visited: HashSet<Value> = HashSet::new();
        let mut cands: Vec<usize> = Vec::new();
        let mut acc = ElementsAcc::with_capacity(8);
        let mut stack: Vec<(Value, bool)> = vec![(root, false)];

        while let Some((cur, expanded)) = stack.pop() {
            if visited.contains(&cur) {
                continue;
            }
            match cur {
                Value::Expr(id) if !expanded => {
                    stack.push((cur, true));
                    let kwargs = self.kwargs_of(id).to_vec();
                    for (_, kv) in kwargs.into_iter().rev() {
                        if !visited.contains(&kv) {
                            stack.push((kv, false));
                        }
                    }
                    let args = self.args_of(id).to_vec();
                    for child in args.into_iter().rev() {
                        if !visited.contains(&child) {
                            stack.push((child, false));
                        }
                    }
                }
                Value::List(lid) if !expanded => {
                    stack.push((cur, true));
                    let children = self.list_children_values(lid);
                    for child in children.into_iter().rev() {
                        if !visited.contains(&child) {
                            stack.push((child, false));
                        }
                    }
                }
                node => {
                    if !visited.insert(node) {
                        continue;
                    }
                    rs.unary_candidate_indices(self, node, &mut cands);
                    for &ridx in &cands {
                        let rule = &rs.rules[ridx];
                        let (matched_slots, _) = rule.try_match_unary(self, node)?;
                        if let Some(slots) = matched_slots {
                            let extracted = rule.rhs.eval(self, &slots)?;
                            acc.push(extracted);
                            break;
                        }
                    }
                }
            }
        }

        Ok(acc.finish_1d(self))
    }

    // --- Read-Only Logical Comparison & Formatting Support (`&self`) ---

    pub(crate) fn logical_list_len<'a>(&'a self, lv: LogicalVal<'a>) -> usize {
        match lv {
            LogicalVal::Val(Value::List(lid)) => self.lists[lid.0 as usize].buffer.len(),
            LogicalVal::TensorSubView { buf, axis, .. } => match buf {
                ListBuffer::TensorInt(tb) => tb.shape[axis],
                ListBuffer::TensorFloat(tb) => tb.shape[axis],
                ListBuffer::TensorGeneric(tb) => tb.shape[axis],
                _ => unreachable!(),
            },
            _ => unreachable!(),
        }
    }

    pub(crate) fn logical_list_child<'a>(&'a self, lv: LogicalVal<'a>, idx0: usize) -> LogicalVal<'a> {
        match lv {
            LogicalVal::Val(Value::List(lid)) => {
                let buf = &self.lists[lid.0 as usize].buffer;
                if let Some(v) = buf.get_1d_0based_opt(idx0) {
                    LogicalVal::Val(v)
                } else {
                    let (off, st0, rank) = match buf {
                        ListBuffer::TensorInt(tb) => (tb.offset, tb.strides[0], tb.rank()),
                        ListBuffer::TensorFloat(tb) => (tb.offset, tb.strides[0], tb.rank()),
                        ListBuffer::TensorGeneric(tb) => (tb.offset, tb.strides[0], tb.rank()),
                        _ => unreachable!(),
                    };
                    let next_off = (off as isize + (idx0 as isize) * st0) as usize;
                    debug_assert!(rank >= 2);
                    LogicalVal::TensorSubView {
                        buf,
                        base_offset: next_off,
                        axis: 1,
                    }
                }
            }
            LogicalVal::TensorSubView {
                buf,
                base_offset,
                axis,
            } => {
                let (st, rank) = match buf {
                    ListBuffer::TensorInt(tb) => (tb.strides[axis], tb.rank()),
                    ListBuffer::TensorFloat(tb) => (tb.strides[axis], tb.rank()),
                    ListBuffer::TensorGeneric(tb) => (tb.strides[axis], tb.rank()),
                    _ => unreachable!(),
                };
                let next_off = (base_offset as isize + (idx0 as isize) * st) as usize;
                if axis + 1 == rank {
                    LogicalVal::Val(buf.tensor_scalar_at_flat(next_off))
                } else {
                    LogicalVal::TensorSubView {
                        buf,
                        base_offset: next_off,
                        axis: axis + 1,
                    }
                }
            }
            _ => unreachable!(),
        }
    }
}

// ============================================================================
// 6. Range Bound Validation Helpers
// ============================================================================

fn resolve_1based_unit_range(
    start: i64,
    end: i64,
    dim: usize,
) -> Result<(usize, usize), EvalError> {
    if start > end {
        return Ok((0, 0));
    }
    if start < 1 {
        return Err(EvalError::OneBasedIndexOutOfBounds {
            index: start,
            len: dim,
        });
    }
    if (end as usize) > dim {
        return Err(EvalError::OneBasedIndexOutOfBounds {
            index: end,
            len: dim,
        });
    }
    let s0 = (start as usize) - 1;
    Ok((s0, (end as usize) - s0))
}

fn resolve_1based_stepped_range(
    start: i64,
    end: i64,
    step: i64,
    dim: usize,
) -> Result<(usize, usize), EvalError> {
    if step == 0 {
        return Err(EvalError::DomainError("slice step cannot be zero"));
    }
    let dim_i64 = dim as i64;
    if step > 0 {
        if start > end {
            return Ok((0, 0));
        }
        if start < 1 || start > dim_i64 {
            return Err(EvalError::OneBasedIndexOutOfBounds {
                index: start,
                len: dim,
            });
        }
        if end < 1 || end > dim_i64 {
            return Err(EvalError::OneBasedIndexOutOfBounds {
                index: end,
                len: dim,
            });
        }
        let count = (((end - start) / step) + 1) as usize;
        Ok(((start as usize) - 1, count))
    } else {
        if start < end {
            return Ok((0, 0));
        }
        if start < 1 || start > dim_i64 {
            return Err(EvalError::OneBasedIndexOutOfBounds {
                index: start,
                len: dim,
            });
        }
        if end < 1 || end > dim_i64 {
            return Err(EvalError::OneBasedIndexOutOfBounds {
                index: end,
                len: dim,
            });
        }
        let count = (((start - end) / (-step)) + 1) as usize;
        Ok(((start as usize) - 1, count))
    }
}

// ============================================================================
// 7. Stage 2.5 Acceptance & Regression Test Suite (v0.3)
// ============================================================================

#[cfg(test)]
mod tests {
    use std::cmp::Ordering;
    use std::sync::Arc;

    use crate::pattern::{Pat, Rhs, Rule};
    use crate::rewrite::{rewrite_fixpoint, RewriteBudget, RewriteError};
    use crate::{DagArena, Domain, EvalError, HeadId, IndexSpec, ListBuffer, SliceBuf, Value};

    #[test]
    fn stage25_acceptance_hilbert_vandermonde_zero_copy_demotion_and_recanonicalize() {
        let mut arena = DagArena::new();

        // 1. 3x3 exact rational Hilbert matrix via `tabulate_callable` (`(i, j) => 1 / (i + j - 1)`):
        let hilbert_rule = arena
            .compile_rule(Rule::pos_tuple(
                "hilbert_entry",
                vec![Pat::var("i"), Pat::var("j")],
                Rhs::int(1) / (Rhs::var("i") + Rhs::var("j") - Rhs::int(1)),
            ))
            .unwrap();
        let shape_3x3 = arena.make_list(vec![Value::int(3), Value::int(3)]);
        let hilbert = arena.tabulate_callable(shape_3x3, hilbert_rule).unwrap();

        let Value::List(h_lid) = hilbert else {
            panic!("expected List");
        };
        // Element (1,1) is `Int(1)`, element (1,2) is `Rational(1/2)` -> promoted on the fly to `TensorGeneric`!
        let h_arc = match arena.list_buffer(h_lid) {
            ListBuffer::TensorGeneric(tb) => {
                assert_eq!(tb.shape, vec![3, 3]);
                assert_eq!(tb.strides, vec![3, 1]);
                assert!(tb.is_contiguous());
                Arc::clone(&tb.data)
            }
            other => panic!("expected TensorGeneric, got {other:?}"),
        };
        assert_eq!(
            arena.format_value(hilbert),
            "[[1, 1/2, 1/3], [1/2, 1/3, 1/4], [1/3, 1/4, 1/5]]"
        );
        let expected_quarter = arena.rational(1, 4).unwrap();
        assert_eq!(
            arena
                .index_multi(hilbert, &[Value::int(2), Value::int(3)])
                .unwrap(),
            expected_quarter
        );

        // 2. 3x3 symbolic Vandermonde matrix via `sym_vec` + `tabulate` (`V[i, j] = x_i^(j - 1)`):
        let xs = arena.sym_vec("x", 3, Domain::Complex);
        assert_eq!(arena.format_value(xs), "[x_1, x_2, x_3]");
        let vandermonde = arena
            .tabulate(&[3, 3], |a, ij| {
                let xi = a.index(xs, Value::int(ij[0]))?;
                a.pow(xi, Value::int(ij[1] - 1))
            })
            .unwrap();

        let Value::List(v_lid) = vandermonde else {
            panic!("expected List");
        };
        let v_arc = match arena.list_buffer(v_lid) {
            ListBuffer::TensorGeneric(tb) => {
                assert_eq!(tb.shape, vec![3, 3]);
                assert_eq!(tb.strides, vec![3, 1]);
                Arc::clone(&tb.data)
            }
            other => panic!("expected TensorGeneric, got {other:?}"),
        };
        assert_eq!(
            arena.format_value(vandermonde),
            "[[1, x_1, x_1^2], [1, x_2, x_2^2], [1, x_3, x_3^2]]"
        );

        // 3. Verify `O(1)` zero-copy `transpose` and `M[2, 3]` vs `M^T[3, 2]` lookup:
        let v_t = arena.transpose(vandermonde).unwrap();
        let Value::List(vt_lid) = v_t else {
            panic!("expected List");
        };
        match arena.list_buffer(vt_lid) {
            ListBuffer::TensorGeneric(tb_t) => {
                assert!(Arc::ptr_eq(&v_arc, &tb_t.data));
                assert_eq!(tb_t.shape, vec![3, 3]);
                assert_eq!(tb_t.strides, vec![1, 3]);
                assert!(!tb_t.is_contiguous());
            }
            other => panic!("expected transposed TensorGeneric, got {other:?}"),
        }
        let x2 = arena.index(xs, Value::int(2)).unwrap();
        let x2_sq = arena.pow(x2, Value::int(2)).unwrap();
        assert_eq!(
            arena
                .index_multi(vandermonde, &[Value::int(2), Value::int(3)])
                .unwrap(),
            x2_sq
        );
        assert_eq!(
            arena
                .index_multi(v_t, &[Value::int(3), Value::int(2)])
                .unwrap(),
            x2_sq
        );
        assert_eq!(
            arena.format_value(v_t),
            "[[1, 1, 1], [x_1, x_2, x_3], [x_1^2, x_2^2, x_3^2]]"
        );

        // 4. Slice row 1 of Hilbert matrix as a zero-copy `SliceBuf`:
        let h_row1 = arena.index(hilbert, Value::int(1)).unwrap();
        let Value::List(hr1_lid) = h_row1 else {
            panic!("expected List");
        };
        match arena.list_buffer(hr1_lid) {
            ListBuffer::Generic(sb) => {
                assert!(Arc::ptr_eq(&h_arc, &sb.data));
                assert_eq!(sb.offset, 0);
                assert_eq!(sb.len, 3);
            }
            other => panic!("expected zero-copy Generic SliceBuf, got {other:?}"),
        }

        // 5. Verify `set_part(hilbert, &[2], [1, 2])` cleanly demotes to a ragged `Generic` list
        //    WITHOUT copying row 1 (or row 3)!
        let short_row = arena.make_list(vec![Value::int(1), Value::int(2)]);
        let demoted = arena.set_part(hilbert, &[2], short_row).unwrap();
        let Value::List(dem_lid) = demoted else {
            panic!("expected List");
        };
        assert!(matches!(arena.list_buffer(dem_lid), ListBuffer::Generic(_)));
        assert_eq!(
            arena.format_value(demoted),
            "[[1, 1/2, 1/3], [1, 2], [1/3, 1/4, 1/5]]"
        );

        let dem_row1 = arena.index(demoted, Value::int(1)).unwrap();
        let Value::List(dr1_lid) = dem_row1 else {
            panic!("expected List");
        };
        match arena.list_buffer(dr1_lid) {
            ListBuffer::Generic(sb) => {
                assert!(Arc::ptr_eq(&h_arc, &sb.data));
                assert_eq!(sb.offset, 0);
                assert_eq!(sb.len, 3);
            }
            other => panic!("expected zero-copy row 1 SliceBuf, got {other:?}"),
        }

        let dem_row3 = arena.index(demoted, Value::int(3)).unwrap();
        let Value::List(dr3_lid) = dem_row3 else {
            panic!("expected List");
        };
        match arena.list_buffer(dr3_lid) {
            ListBuffer::Generic(sb) => {
                assert!(Arc::ptr_eq(&h_arc, &sb.data));
                assert_eq!(sb.offset, 6);
                assert_eq!(sb.len, 3);
            }
            other => panic!("expected zero-copy row 3 SliceBuf, got {other:?}"),
        }
        // Original `hilbert` remains completely untouched:
        assert_eq!(
            arena.format_value(hilbert),
            "[[1, 1/2, 1/3], [1/2, 1/3, 1/4], [1/3, 1/4, 1/5]]"
        );

        // 6. Verify `set_part` on `Add` and `Mul` `Expr` nodes re-canonicalizes properly:
        let x = arena.sym("x");
        let y = arena.sym("y");
        let z = arena.sym("z");

        let two_x = arena.mul(Value::int(2), x).unwrap();
        let sum_expr = arena.add_many(vec![two_x, y, z]).unwrap();
        // Replace arg 2 (`y`) with `x` -> `2*x + x + z` -> canonicalizes to `3*x + z`!
        let updated_sum = arena.set_part(sum_expr, &[2], x).unwrap();
        let three_x = arena.mul(Value::int(3), x).unwrap();
        assert_eq!(updated_sum, arena.add(three_x, z).unwrap());
        assert_eq!(arena.format_value(updated_sum), "3*x + z");

        let prod_expr = arena.mul_many(vec![x, y, z]).unwrap();
        // Replace arg 2 (`y`) with `x` -> `x * x * z` -> canonicalizes to `x^2 * z`!
        let updated_prod = arena.set_part(prod_expr, &[2], x).unwrap();
        let x_sq = arena.pow(x, Value::int(2)).unwrap();
        assert_eq!(updated_prod, arena.mul(x_sq, z).unwrap());
        // Replace arg 1 (`x`) with exact `0` -> annihilates to `0`!
        assert_eq!(
            arena.set_part(prod_expr, &[1], Value::int(0)).unwrap(),
            Value::int(0)
        );
    }

    #[test]
    fn slicebuf_zero_copy_tail_recursion_in_place_push_and_compacting_cow() {
        // 1. Standalone `SliceBuf` in-place tail append vs compacting CoW on sub-slice:
        let mut sb = SliceBuf::new(vec![10i64, 20, 30, 40, 50]);
        let orig_ptr = Arc::as_ptr(&sb.data);
        sb.push(60);
        // Uniquely owned at physical tail -> mutated in place (`strong_count == 1`)!
        assert_eq!(sb.as_slice(), &[10, 20, 30, 40, 50, 60]);
        assert_eq!(Arc::as_ptr(&sb.data), orig_ptr);

        // Zero-copy interior slice `[20, 30]`:
        let mut sub = sb.slice(1, 2);
        assert!(Arc::ptr_eq(&sb.data, &sub.data));
        assert_eq!(sub.as_slice(), &[20, 30]);

        // Mutating `sub` compacts ONLY the 2-element window into a fresh `Vec` (`offset == 0`)!
        sub.set_0based(0, 99);
        assert_eq!(sub.as_slice(), &[99, 30]);
        assert_eq!(sub.offset, 0);
        assert_eq!(sub.data.len(), 2);
        assert_eq!(sb.as_slice(), &[10, 20, 30, 40, 50, 60]);

        // 2. Recursive `[head, ..tail]` pattern matching over a slice of a 500-element list shares a single `Arc<Vec<i64>>`:
        let mut arena = DagArena::new();
        let big = arena.range_int(1, 500, 1).unwrap();
        let Value::List(big_lid) = big else {
            unreachable!()
        };
        let big_arc = match arena.list_buffer(big_lid) {
            ListBuffer::DenseInt(s) => Arc::clone(&s.data),
            _ => unreachable!(),
        };

        let sum_slot = arena.alloc_fn_slot("sum_rec");
        let sum_fn = arena
            .compile_ruleset(vec![
                Rule::new("empty", Pat::list(vec![]), Rhs::int(0)),
                Rule::new(
                    "cons",
                    Pat::list(vec![Pat::var("h"), Pat::rest("t")]),
                    Rhs::var("h") + Rhs::call_fn(sum_slot, vec![Rhs::var("t")]),
                ),
            ])
            .unwrap();
        arena.bind_fn_slot(sum_slot, sum_fn).unwrap();

        let first_40 = arena.list_slice_1based(big_lid, 1, 40).unwrap();
        let total = arena.call_callable(sum_fn, &[first_40], &[]).unwrap();
        assert_eq!(total, Value::int(40 * 41 / 2));

        // Verify via `set_part` on a tiny slice of `big` that Compacting CoW allocates a 3-element Vec:
        let tiny_slice = arena.list_slice_1based(big_lid, 100, 102).unwrap();
        let Value::List(ts_lid) = tiny_slice else {
            unreachable!()
        };
        if let ListBuffer::DenseInt(ts_sb) = arena.list_buffer(ts_lid) {
            assert!(Arc::ptr_eq(&big_arc, &ts_sb.data));
            assert_eq!(ts_sb.offset, 99);
            assert_eq!(ts_sb.len, 3);
        } else {
            panic!("expected DenseInt slice");
        }

        let mutated_tiny = arena.set_part(tiny_slice, &[2], Value::int(-1)).unwrap();
        let Value::List(mt_lid) = mutated_tiny else {
            unreachable!()
        };
        if let ListBuffer::DenseInt(mt_sb) = arena.list_buffer(mt_lid) {
            assert!(!Arc::ptr_eq(&big_arc, &mt_sb.data));
            assert_eq!(mt_sb.offset, 0);
            assert_eq!(mt_sb.data.len(), 3);
            assert_eq!(mt_sb.as_slice(), &[100, -1, 102]);
        } else {
            panic!("expected compacted DenseInt");
        }
    }

    #[test]
    fn packed_vs_unpacked_logical_equality_total_order_and_nd_slicing() {
        let mut arena = DagArena::new();

        // `make_list` auto-packs rectangular nested lists into `TensorInt`:
        let r1 = arena.make_list(vec![Value::int(1), Value::int(2)]);
        let r2 = arena.make_list(vec![Value::int(3), Value::int(4)]);
        let packed_mat = arena.make_list(vec![r1, r2]);
        let Value::List(pm_lid) = packed_mat else {
            unreachable!()
        };
        assert!(matches!(
            arena.list_buffer(pm_lid),
            ListBuffer::TensorInt(_)
        ));

        // Construct an unpacked `Generic` list of the exact same two `DenseInt` rows:
        let unpacked_mat = arena.alloc_generic_unpacked(SliceBuf::new(vec![r1, r2]));
        let Value::List(um_lid) = unpacked_mat else {
            unreachable!()
        };
        assert!(matches!(arena.list_buffer(um_lid), ListBuffer::Generic(_)));
        assert_ne!(pm_lid, um_lid);

        // Spec §5.2 & §6: Packed `TensorInt` compares logically equal and `Ordering::Equal` to unpacked `Generic`!
        assert!(arena.logical_eq(packed_mat, unpacked_mat));
        assert!(arena.structural_eq(packed_mat, unpacked_mat));
        assert_eq!(
            arena.eq_rel(packed_mat, unpacked_mat).unwrap(),
            Value::Bool(true)
        );
        assert_eq!(
            arena.ne_rel(packed_mat, unpacked_mat).unwrap(),
            Value::Bool(false)
        );
        assert_eq!(arena.total_cmp(packed_mat, unpacked_mat), Ordering::Equal);

        // Expressions wrapping logically identical matrices cancel in `Add`:
        let f = arena.intern_head("f");
        let f_packed = arena.app(f, vec![packed_mat]).unwrap();
        let f_unpacked = arena.app(f, vec![unpacked_mat]).unwrap();
        assert_eq!(arena.sub(f_packed, f_unpacked).unwrap(), Value::int(0));

        // Mixed `Int(0)` and `Float(0.0)` rows pack into `TensorGeneric` without coercing exact `0` to `0.0`!
        let exact_row = arena.make_list(vec![Value::int(0), Value::int(1)]);
        let float_row = arena.make_list(vec![Value::float(0.0), Value::float(2.0)]);
        let mixed_mat = arena.make_list(vec![exact_row, float_row]);
        let Value::List(mm_lid) = mixed_mat else {
            unreachable!()
        };
        assert!(matches!(
            arena.list_buffer(mm_lid),
            ListBuffer::TensorGeneric(_)
        ));
        assert_eq!(
            arena
                .index_multi(mixed_mat, &[Value::int(1), Value::int(1)])
                .unwrap(),
            Value::int(0)
        );
        assert_eq!(
            arena
                .index_multi(mixed_mat, &[Value::int(2), Value::int(1)])
                .unwrap(),
            Value::float(0.0)
        );

        // 3D tensor `[2, 3, 4]` zero-copy `reshape`, `slice_nd`, `permute_axes_1based`, and gather `xs[[3, 1, 3]]`:
        let flat_24 = arena.range_int(1, 24, 1).unwrap();
        let t3d = arena.reshape(flat_24, &[2, 3, 4]).unwrap();
        let Value::List(t3_lid) = t3d else {
            unreachable!()
        };
        assert!(matches!(
            arena.list_buffer(t3_lid),
            ListBuffer::TensorInt(tb) if tb.shape == vec![2, 3, 4]
        ));
        assert_eq!(
            arena
                .index_multi(t3d, &[Value::int(2), Value::int(3), Value::int(4)])
                .unwrap(),
            Value::int(24)
        );

        // `slice_nd`: `t3d[2, 3..1..-1, 2..3]` -> 2D `3 x 2` strided sub-view with negative step!
        let sub_view = arena
            .slice_nd(
                t3d,
                &[
                    IndexSpec::Index(2),
                    IndexSpec::SteppedRange {
                        start: 3,
                        end: 1,
                        step: -1,
                    },
                    IndexSpec::Range { start: 2, end: 3 },
                ],
            )
            .unwrap();
        assert_eq!(
            arena.format_value(sub_view),
            "[[22, 23], [18, 19], [14, 15]]"
        );

        // Gather slice `xs[[3, 1, 3]]`:
        let xs = arena.make_list(vec![Value::int(10), Value::int(20), Value::int(30)]);
        let gather_idx = arena.make_list(vec![Value::int(3), Value::int(1), Value::int(3)]);
        let gathered = arena.index(xs, gather_idx).unwrap();
        assert_eq!(arena.format_value(gathered), "[30, 10, 30]");

        // Multi-dim symbolic lifting `A[i, j]` -> `Index(A, i, j)` formatted as `"A[i, j]"`:
        let a_sym = arena.sym("A");
        let i_sym = arena.sym("i");
        let j_sym = arena.sym("j");
        let a_ij = arena.index_multi(a_sym, &[i_sym, j_sym]).unwrap();
        assert_eq!(arena.format_value(a_ij), "A[i, j]");
        assert_eq!(
            arena.app(HeadId::INDEX, vec![a_sym, i_sym, j_sym]).unwrap(),
            a_ij
        );
    }

    #[test]
    fn generators_structural_combinators_and_dag_memoized_collect() {
        let mut arena = DagArena::new();

        // 1. `zeros`, `ones`, `eye`, `diag`, `sym_mat`, `linspace`, `logspace`:
        let z = arena.zeros(&[2, 3]).unwrap();
        assert_eq!(arena.format_value(z), "[[0, 0, 0], [0, 0, 0]]");
        let o = arena.ones(&[2, 2]).unwrap();
        assert_eq!(arena.format_value(o), "[[1, 1], [1, 1]]");

        let id3 = arena.eye(3).unwrap();
        assert_eq!(arena.format_value(id3), "[[1, 0, 0], [0, 1, 0], [0, 0, 1]]");
        let main_diag = arena.diag(id3, 0).unwrap();
        assert_eq!(arena.format_value(main_diag), "[1, 1, 1]");

        let v = arena.make_list(vec![Value::int(5), Value::int(6)]);
        let super_diag = arena.diag(v, 1).unwrap();
        assert_eq!(
            arena.format_value(super_diag),
            "[[0, 5, 0], [0, 0, 6], [0, 0, 0]]"
        );
        let extracted_diag = arena.diag(super_diag, 1).unwrap();
        assert!(arena.structural_eq(extracted_diag, v));

        let sm = arena.sym_mat("m", [2, 2], Domain::Real).unwrap();
        assert_eq!(arena.format_value(sm), "[[m_{1,1}, m_{1,2}], [m_{2,1}, m_{2,2}]]");

        let pi = arena.sym("pi");
        let sym_grid = arena.linspace(Value::int(0), pi, 5).unwrap();
        assert_eq!(
            arena.format_value(sym_grid),
            "[0, 1/4*pi, 1/2*pi, 3/4*pi, pi]"
        );
        let float_grid = arena
            .linspace(Value::float(0.0), Value::float(1.0), 5)
            .unwrap();
        assert_eq!(arena.format_value(float_grid), "[0.0, 0.25, 0.5, 0.75, 1.0]");
        let log_grid = arena.logspace(Value::int(0), Value::int(3), 4).unwrap();
        assert_eq!(arena.format_value(log_grid), "[1, 10, 100, 1000]");

        // 2. `nest`, `nest_list`, `nest_while`:
        let step_rule = arena
            .compile_rule(Rule::new("step", Pat::var("x"), Rhs::int(2) * Rhs::var("x") + Rhs::int(1)))
            .unwrap();
        let nl = arena
            .nest_list_callable(step_rule, Value::int(1), 4)
            .unwrap();
        assert_eq!(arena.format_value(nl), "[1, 3, 7, 15, 31]");
        assert_eq!(
            arena.nest_callable(step_rule, Value::int(1), 4).unwrap(),
            Value::int(31)
        );

        let nw = arena
            .nest_while(
                Value::int(1),
                100,
                |a, x| a.mul(Value::int(2), x),
                |a, x| a.concrete_lt(x, Value::int(50)),
            )
            .unwrap();
        assert_eq!(nw, Value::int(64));
        assert_eq!(
            arena.nest_while(
                Value::int(1),
                3,
                |a, x| a.add(x, Value::int(1)),
                |_, _| Ok(true)
            ),
            Err(EvalError::StepLimitExceeded { max_steps: 3 })
        );

        // 3. `flatten`, `flatten_head`, `chunk`, `zip`, `zip_with`, `outer`, `map_elements`, `filter`, `fold`, `scan`:
        let row_a = arena.make_list(vec![Value::int(1), Value::int(2)]);
        let row_b = arena.make_list(vec![Value::int(3), Value::int(4), Value::int(5)]);
        let ragged_ints = arena.alloc_generic_unpacked(SliceBuf::new(vec![row_a, row_b]));
        let flat_ints = arena.flatten(ragged_ints, None).unwrap();
        let Value::List(fi_lid) = flat_ints else {
            unreachable!()
        };
        assert!(matches!(arena.list_buffer(fi_lid), ListBuffer::DenseInt(_)));
        assert_eq!(arena.format_value(flat_ints), "[1, 2, 3, 4, 5]");

        // Sliding window `chunk([1, 2, 3, 4, 5], 3, Some(1))` -> zero-copy `StridedBuf`!
        let windows = arena.chunk(flat_ints, 3, Some(1)).unwrap();
        assert_eq!(
            arena.format_value(windows),
            "[[1, 2, 3], [2, 3, 4], [3, 4, 5]]"
        );
        // Remainder `chunk([1, 2, 3, 4, 5], 2, None)` -> `[[1, 2], [3, 4], [5]]`
        let part_rem = arena.chunk(flat_ints, 2, None).unwrap();
        assert_eq!(arena.format_value(part_rem), "[[1, 2], [3, 4], [5]]");

        let h = arena.intern_head("op");
        let a = arena.sym("a");
        let b = arena.sym("b");
        let c = arena.sym("c");
        let nested_h = {
            let bc = arena.app(h, vec![b, c]).unwrap();
            arena.app(h, vec![a, bc]).unwrap()
        };
        let flat_h = arena.flatten_head(nested_h, h).unwrap();
        assert_eq!(arena.format_value(flat_h), "op(a, b, c)");

        // `with_head([a, b, c], ADD)` -> `a + b + c`!
        let abc_list = arena.make_list(vec![a, b, c]);
        assert_eq!(
            arena.with_head(abc_list, HeadId::ADD).unwrap(),
            arena.add_many(vec![a, b, c]).unwrap()
        );
        let syms_list = arena.symbols(nested_h);
        assert_eq!(arena.format_value(syms_list), "[a, b, c]");

        let v1 = arena.make_list(vec![Value::int(1), Value::int(2), Value::int(3)]);
        let v2 = arena.make_list(vec![Value::int(10), Value::int(20), Value::int(30)]);
        let zipped = arena.zip(&[v1, v2]).unwrap();
        assert_eq!(arena.format_value(zipped), "[[1, 10], [2, 20], [3, 30]]");
        let zipped_sum = arena.zip_with(v1, v2, |ar, x, y| ar.add(x, y)).unwrap();
        assert_eq!(arena.format_value(zipped_sum), "[11, 22, 33]");
        let mult_table = arena.outer(v1, v2, |ar, x, y| ar.mul(x, y)).unwrap();
        assert_eq!(
            arena.format_value(mult_table),
            "[[10, 20, 30], [20, 40, 60], [30, 60, 90]]"
        );

        let sq_table = arena
            .map_elements(mult_table, |ar, elem| ar.div(elem, Value::int(10)))
            .unwrap();
        assert_eq!(arena.format_value(sq_table), "[[1, 2, 3], [2, 4, 6], [3, 6, 9]]");

        let evens = arena
            .filter(flat_ints, |_, x| match x {
                Value::Int(n) => Ok(n % 2 == 0),
                _ => Ok(false),
            })
            .unwrap();
        assert_eq!(arena.format_value(evens), "[2, 4]");
        assert_eq!(
            arena
                .fold(flat_ints, Value::int(0), |ar, acc, x| ar.add(acc, x))
                .unwrap(),
            Value::int(15)
        );
        let scanned = arena
            .scan(flat_ints, Value::int(0), |ar, acc, x| ar.add(acc, x))
            .unwrap();
        assert_eq!(arena.format_value(scanned), "[1, 3, 6, 10, 15]");

        // 4. DAG-memoized `collect` over a 40-level exponentially shared binary DAG ($2^{40}$ tree paths!):
        let sin_a = arena.sin(a).unwrap();
        let sin_b = arena.sin(b).unwrap();
        let pair_h = arena.intern_head("pair");
        let mut dag = arena.app(pair_h, vec![sin_a, sin_b]).unwrap();
        for _ in 0..40 {
            dag = arena.app(pair_h, vec![dag, dag]).unwrap();
        }

        let extract_sin_arg = arena
            .compile_rule(Rule::new("sin_arg", Pat::sin(Pat::var("u")), Rhs::var("u")))
            .unwrap();
        let collected = arena.collect(dag, extract_sin_arg).unwrap();
        assert_eq!(arena.format_value(collected), "[a, b]");

        // 5. Rewriting & cycle detection over packed `Tensor*` matrices:
        let swap_rows = arena
            .compile_rule(Rule::new(
                "swap_2_rows",
                Pat::list(vec![Pat::var("r1"), Pat::var("r2")]),
                Rhs::list(vec![Rhs::var("r2"), Rhs::var("r1")]),
            ))
            .unwrap();
        let mat2 = arena.tabulate(&[2, 2], |_, ij| Ok(Value::int(ij[0] * 10 + ij[1]))).unwrap();
        assert!(matches!(
            rewrite_fixpoint(&mut arena, mat2, swap_rows, RewriteBudget::default()),
            Err(RewriteError::CycleDetected { .. })
        ));
    }

    #[test]
    fn deep_part_updates_transposed_cow_symbolic_matrix_rewrite_and_chop() {
        let mut arena = DagArena::new();
        let x = arena.sym("x");
        let y = arena.sym("y");

        // 1. Deep `set_part` / `update_part_callable` inside an `Expr` cell of a `TensorGeneric` matrix!
        let two_x = arena.mul(Value::int(2), x).unwrap();
        let expr_cell = arena.add(two_x, y).unwrap(); // `2*x + y`
        let row1 = arena.make_list(vec![Value::int(1), expr_cell]);
        let row2 = arena.make_list(vec![Value::int(0), Value::int(1)]);
        let sym_mat = arena.make_list(vec![row1, row2]);
        let Value::List(sm_lid) = sym_mat else {
            unreachable!()
        };
        assert!(matches!(
            arena.list_buffer(sm_lid),
            ListBuffer::TensorGeneric(_)
        ));
        assert_eq!(arena.part(sym_mat, &[1, 2, 2]).unwrap(), y);

        // Replace `y` inside `sym_mat[1, 2]` (`2*x + y`) with `x` -> re-canonicalizes cell to `3*x`!
        let updated_mat = arena.set_part(sym_mat, &[1, 2, 2], x).unwrap();
        assert_eq!(
            arena.format_value(updated_mat),
            "[[1, 3*x], [0, 1]]"
        );

        let double_rule = arena
            .compile_rule(Rule::new("dbl", Pat::var("u"), Rhs::int(2) * Rhs::var("u")))
            .unwrap();
        let doubled_cell_mat = arena
            .update_part_callable(updated_mat, &[1, 2], double_rule)
            .unwrap();
        assert_eq!(arena.format_value(doubled_cell_mat), "[[1, 6*x], [0, 1]]");

        // 2. `set_part` on a transposed `TensorInt` compacts cleanly without mutating the original matrix:
        let base_m = arena
            .tabulate(&[2, 3], |_, ij| Ok(Value::int((ij[0] - 1) * 3 + ij[1])))
            .unwrap();
        let base_t = arena.transpose(base_m).unwrap();
        let edited_t = arena.set_part(base_t, &[3, 1], Value::int(99)).unwrap();
        assert_eq!(arena.format_value(base_m), "[[1, 2, 3], [4, 5, 6]]");
        assert_eq!(arena.format_value(base_t), "[[1, 4], [2, 5], [3, 6]]");
        assert_eq!(arena.format_value(edited_t), "[[1, 4], [2, 5], [99, 6]]");

        // 3. Rewriting a symbolic `TensorGeneric` `[[sin(x)^2 + cos(x)^2, 0], [0, 1]]` auto-packs to `TensorInt`!
        let sin_x2 = {
            let sx = arena.sin(x).unwrap();
            arena.pow(sx, Value::int(2)).unwrap()
        };
        let cos_x2 = {
            let cx = arena.cos(x).unwrap();
            arena.pow(cx, Value::int(2)).unwrap()
        };
        let trig_one = arena.add(sin_x2, cos_x2).unwrap();
        let tr1 = arena.make_list(vec![trig_one, Value::int(0)]);
        let tr2 = arena.make_list(vec![Value::int(0), Value::int(1)]);
        let trig_mat = arena.make_list(vec![tr1, tr2]);
        let pythag = arena
            .compile_rule(Rule::new(
                "pythag",
                Pat::pow(Pat::sin(Pat::var("a")), Pat::int(2))
                    + Pat::pow(Pat::cos(Pat::var("a")), Pat::int(2)),
                Rhs::int(1),
            ))
            .unwrap();
        let simplified =
            rewrite_fixpoint(&mut arena, trig_mat, pythag, RewriteBudget::default()).unwrap();
        let Value::List(simp_lid) = simplified else {
            unreachable!()
        };
        assert!(matches!(
            arena.list_buffer(simp_lid),
            ListBuffer::TensorInt(_)
        ));
        let eye2 = arena.eye(2).unwrap();
        assert!(arena.structural_eq(simplified, eye2));

        // 4. `chop` on `TensorFloat` replaces near-zero floats with exact `Int(0)`:
        let nr1 = arena.make_list(vec![Value::float(1.0), Value::float(1e-15)]);
        let nr2 = arena.make_list(vec![Value::float(-1e-16), Value::float(2.0)]);
        let noisy_eye = arena.make_list(vec![nr1, nr2]);
        let chopped = arena.chop(noisy_eye, 1e-12).unwrap();
        assert_eq!(arena.format_value(chopped), "[[1.0, 0], [0, 2.0]]");
        assert_eq!(
            arena
                .index_multi(chopped, &[Value::int(1), Value::int(2)])
                .unwrap(),
            Value::int(0)
        );
    }

    #[test]
    fn v04_fixes_empty_slices_zero_copy_index_with_end_stepped_views_and_builtin_pipes() {
        use crate::pattern::Guard;
        use crate::{BuiltinId, IndexArg};

        let mut arena = DagArena::new();

        // 1. Fix #1 & #2: `1..5` materializes `[1, 2, 3, 4, 5]`; `xs[2..end-1]` preserves `SliceBuf`
        //    sharing on length >= 3 AND returns `[]` cleanly on length 2, 1, and 0 (`a > b -> []`),
        //    while still rejecting out-of-bounds non-empty slices (`a <= b`).
        let xs = arena
            .range_inclusive(Value::int(1), Value::int(5))
            .unwrap();
        assert_eq!(arena.format_value(xs), "[1, 2, 3, 4, 5]");
        let Value::List(xs_lid) = xs else {
            unreachable!()
        };
        let xs_arc = match arena.list_buffer(xs_lid) {
            ListBuffer::DenseInt(sb) => Arc::clone(&sb.data),
            _ => unreachable!(),
        };

        let eval_2_to_end_minus_1 = |ar: &mut DagArena, target: Value| {
            ar.index_with_end(target, 1, |a, _ax, end_val| {
                let stop = a.sub(end_val, Value::int(1))?;
                Ok(IndexArg::Range {
                    start: Value::int(2),
                    stop,
                })
            })
        };

        let mid = eval_2_to_end_minus_1(&mut arena, xs).unwrap();
        assert_eq!(arena.format_value(mid), "[2, 3, 4]");
        let Value::List(mid_lid) = mid else {
            unreachable!()
        };
        match arena.list_buffer(mid_lid) {
            ListBuffer::DenseInt(sb) => {
                assert!(Arc::ptr_eq(&xs_arc, &sb.data));
                assert_eq!(sb.offset, 1);
                assert_eq!(sb.len, 3);
            }
            other => panic!("expected zero-copy DenseInt SliceBuf, got {other:?}"),
        }

        for len in [2usize, 1, 0] {
            let short = arena.range_int(10, 10 + (len as i64) - 1, 1).unwrap();
            let sliced_short = eval_2_to_end_minus_1(&mut arena, short).unwrap();
            assert_eq!(arena.format_value(sliced_short), "[]");
        }
        let rev_empty = arena.list_slice_1based(xs_lid, 5, 2).unwrap();
        assert_eq!(arena.format_value(rev_empty), "[]");
        // Non-empty out-of-bounds (`a <= b`) still raises `OneBasedIndexOutOfBounds`:
        assert_eq!(
            arena.list_slice_1based(xs_lid, 0, 2),
            Err(EvalError::OneBasedIndexOutOfBounds { index: 0, len: 5 })
        );
        assert_eq!(
            arena.list_slice_1based(xs_lid, 2, 6),
            Err(EvalError::OneBasedIndexOutOfBounds { index: 6, len: 5 })
        );

        // Ragged nested `end` resolution: `ragged[2, 2..end-1]` resolves `end = 4` on row 2!
        let r1 = arena.make_list(vec![Value::int(10), Value::int(20)]);
        let r2 = arena.make_list(vec![
            Value::int(30),
            Value::int(40),
            Value::int(50),
            Value::int(60),
        ]);
        let Value::List(r2_lid) = r2 else {
            unreachable!()
        };
        let r2_arc = match arena.list_buffer(r2_lid) {
            ListBuffer::DenseInt(sb) => Arc::clone(&sb.data),
            _ => unreachable!(),
        };
        let ragged = arena.alloc_generic_unpacked(SliceBuf::new(vec![r1, r2]));
        let ragged_sub = arena
            .index_with_end(ragged, 2, |a, ax, end_val| {
                if ax == 0 {
                    Ok(IndexArg::Scalar(Value::int(2)))
                } else {
                    let stop = a.sub(end_val, Value::int(1))?;
                    Ok(IndexArg::Range {
                        start: Value::int(2),
                        stop,
                    })
                }
            })
            .unwrap();
        assert_eq!(arena.format_value(ragged_sub), "[40, 50]");
        let Value::List(rs_lid) = ragged_sub else {
            unreachable!()
        };
        match arena.list_buffer(rs_lid) {
            ListBuffer::DenseInt(sb) => assert!(Arc::ptr_eq(&r2_arc, &sb.data)),
            other => panic!("expected zero-copy DenseInt SliceBuf, got {other:?}"),
        }

        // Symbolic range & `end` lifting (`0..pi`, `(i+1)..(n-1)`, `A[1..n, j]`, `v[2..end-1]`):
        let pi = arena.sym("pi");
        let i_sym = arena.sym("i");
        let n_sym = arena.sym("n");
        let j_sym = arena.sym("j");
        let a_sym = arena.sym("A");
        let v_sym = arena.sym("v");

        let zero_to_pi = arena.range_inclusive(Value::int(0), pi).unwrap();
        assert_eq!(arena.format_value(zero_to_pi), "0..pi");

        let i_plus_1 = arena.add(i_sym, Value::int(1)).unwrap();
        let n_minus_1 = arena.sub(n_sym, Value::int(1)).unwrap();
        let sym_span = arena.range_inclusive(i_plus_1, n_minus_1).unwrap();
        assert_eq!(arena.format_value(sym_span), "1 + i..-1 + n");

        let a_slice_sym = arena
            .index_args(
                a_sym,
                &[
                    IndexArg::Range {
                        start: Value::int(1),
                        stop: n_sym,
                    },
                    IndexArg::Scalar(j_sym),
                ],
            )
            .unwrap();
        assert_eq!(arena.format_value(a_slice_sym), "A[1..n, j]");

        let v_end_sym = eval_2_to_end_minus_1(&mut arena, v_sym).unwrap();
        assert_eq!(arena.format_value(v_end_sym), "v[2..-1 + end]");

        // 2. Fix #3: `M[range(1, end, step: 2), 2..end]` via `IndexArg::SteppedRange` keeps `O(1)` strided view!
        let flat_16 = arena.range_int(1, 16, 1).unwrap();
        let mat_4x4 = arena.reshape(flat_16, &[4, 4]).unwrap();
        let Value::List(m4_lid) = mat_4x4 else {
            unreachable!()
        };
        let m4_arc = match arena.list_buffer(m4_lid) {
            ListBuffer::TensorInt(tb) => Arc::clone(&tb.data),
            _ => unreachable!(),
        };
        let stepped_sub = arena
            .index_with_end(mat_4x4, 2, |_a, ax, end_val| {
                if ax == 0 {
                    Ok(IndexArg::SteppedRange {
                        start: Value::int(1),
                        stop: end_val,
                        step: Value::int(2),
                    })
                } else {
                    Ok(IndexArg::Range {
                        start: Value::int(2),
                        stop: end_val,
                    })
                }
            })
            .unwrap();
        assert_eq!(
            arena.format_value(stepped_sub),
            "[[2, 3, 4], [10, 11, 12]]"
        );
        let Value::List(ss_lid) = stepped_sub else {
            unreachable!()
        };
        match arena.list_buffer(ss_lid) {
            ListBuffer::TensorInt(tb) => {
                assert!(Arc::ptr_eq(&m4_arc, &tb.data));
                assert_eq!(tb.shape, vec![2, 3]);
                assert_eq!(tb.strides, vec![8, 1]);
            }
            other => panic!("expected zero-copy strided TensorInt, got {other:?}"),
        }

        // 3. Fix #4: First-class `Value::Builtin`, strict unary `pipe`, and `_`-desugared pipelines!
        let sin_fn = arena.builtin("sin").unwrap();
        let exp_fn = arena.builtin("exp").unwrap();
        let map_fn = arena.builtin("map").unwrap();
        let subst_fn = arena.builtin("subst").unwrap();
        let range_fn = arena.builtin("range").unwrap();
        let pow_fn = arena.builtin("Pow").unwrap();

        // `t | sin | exp` -> `exp(sin(t))`; concrete `0 | sin | exp` -> `1`
        let t = arena.sym("t");
        let piped_sym = arena.pipe_chain(t, &[sin_fn, exp_fn]).unwrap();
        assert_eq!(arena.format_value(piped_sym), "exp(sin(t))");
        let piped_num = arena.pipe_chain(Value::int(0), &[sin_fn, exp_fn]).unwrap();
        assert_eq!(piped_num, Value::int(1));

        // Strict unary pipe rejects non-unary builtins and non-callables:
        assert_eq!(
            arena.pipe(t, pow_fn),
            Err(EvalError::ArityMismatch {
                callable: "Pow".into(),
                expected_min: 2,
                expected_max: Some(2),
                found: 1,
            })
        );
        assert_eq!(arena.pipe(t, Value::int(42)), Err(EvalError::NotCallable));

        // `expr | diff(_, t) | subst(_, ^t => 0.5)` where `expr = t^3 + 2*t` (`diff = 3*t^2 + 2` -> `2.75` at `t = 0.5`)
        let diff_slot = arena.alloc_fn_slot("diff");
        let call_diff = |e: Rhs, v: Rhs| Rhs::call_fn(diff_slot, vec![e, v]);
        let diff_fn = arena
            .compile_ruleset(vec![
                Rule::pos_tuple("c", vec![Pat::var("c"), Pat::var("v")], Rhs::int(0))
                    .where_guard(Guard::is_sym("v").and(Guard::free_of(Rhs::var("c"), Rhs::var("v")))),
                Rule::pos_tuple("v", vec![Pat::var("v"), Pat::var("v")], Rhs::int(1))
                    .where_guard(Guard::is_sym("v")),
                Rule::pos_tuple(
                    "add",
                    vec![Pat::var("u") + Pat::var("w"), Pat::var("v")],
                    call_diff(Rhs::var("u"), Rhs::var("v"))
                        + call_diff(Rhs::var("w"), Rhs::var("v")),
                )
                .where_guard(Guard::is_sym("v")),
                Rule::pos_tuple(
                    "mul",
                    vec![Pat::var("u") * Pat::var("w"), Pat::var("v")],
                    call_diff(Rhs::var("u"), Rhs::var("v")) * Rhs::var("w")
                        + Rhs::var("u") * call_diff(Rhs::var("w"), Rhs::var("v")),
                )
                .where_guard(Guard::is_sym("v")),
                Rule::pos_tuple(
                    "pow",
                    vec![Pat::pow(Pat::var("u"), Pat::var("n")), Pat::var("v")],
                    Rhs::var("n")
                        * Rhs::pow(Rhs::var("u"), Rhs::var("n") - Rhs::int(1))
                        * call_diff(Rhs::var("u"), Rhs::var("v")),
                )
                .where_guard(Guard::is_sym("v").and(Guard::is_int_lit("n"))),
            ])
            .unwrap();
        arena.bind_fn_slot(diff_slot, diff_fn).unwrap();

        // Desugared `diff(_, t)` -> `__p1 => diff(__p1, t)`:
        let diff_wrt_t = arena
            .compile_rule(Rule::new(
                "diff_hole",
                Pat::var("__p1"),
                Rhs::call(Rhs::lit(diff_fn), vec![Rhs::var("__p1"), Rhs::lit(t)]),
            ))
            .unwrap();
        // Desugared `subst(_, ^t => 0.5)` -> `__p1 => subst(__p1, ^t => 0.5)`:
        let pin_t_half = arena
            .compile_rule(Rule::new("t_half", Pat::pin(t), Rhs::float(0.5)))
            .unwrap();
        let subst_t_half = arena
            .compile_rule(Rule::new(
                "subst_hole",
                Pat::var("__p1"),
                Rhs::call(
                    Rhs::lit(subst_fn),
                    vec![Rhs::var("__p1"), Rhs::lit(pin_t_half)],
                ),
            ))
            .unwrap();

        let t3 = arena.pow(t, Value::int(3)).unwrap();
        let two_t = arena.mul(Value::int(2), t).unwrap();
        let expr = arena.add(t3, two_t).unwrap();
        let pipeline_val = arena
            .pipe_chain(expr, &[diff_wrt_t, subst_t_half])
            .unwrap();
        assert_eq!(pipeline_val, Value::float(2.75));

        // `pairs | map(_, p => p[1]^2)` where `pairs = [[3, 10], [4, 20], [5, 30]]` -> `[9, 16, 25]`:
        let p_first_sq = arena
            .compile_rule(Rule::new(
                "first_sq",
                Pat::var("p"),
                Rhs::pow(Rhs::index(Rhs::var("p"), Rhs::int(1)), Rhs::int(2)),
            ))
            .unwrap();
        let map_first_sq = arena
            .compile_rule(Rule::new(
                "map_hole",
                Pat::var("__p1"),
                Rhs::call(
                    Rhs::lit(map_fn),
                    vec![Rhs::var("__p1"), Rhs::lit(p_first_sq)],
                ),
            ))
            .unwrap();
        let p1 = arena.make_list(vec![Value::int(3), Value::int(10)]);
        let p2 = arena.make_list(vec![Value::int(4), Value::int(20)]);
        let p3 = arena.make_list(vec![Value::int(5), Value::int(30)]);
        let pairs = arena.make_list(vec![p1, p2, p3]);
        let mapped_pairs = arena.pipe(pairs, map_first_sq).unwrap();
        assert_eq!(arena.format_value(mapped_pairs), "[9, 16, 25]");

        // Higher-order builtin passing (`map([0, t], sin)`) and keyword `range(0, 1, step: 1/4)`:
        let zero_and_t = arena.make_list(vec![Value::int(0), t]);
        let sin_mapped = arena
            .call_callable(map_fn, &[zero_and_t, sin_fn], &[])
            .unwrap();
        assert_eq!(arena.format_value(sin_mapped), "[0, sin(t)]");

        let step_key = arena.intern_key("step");
        let quarter = arena.rational(1, 4).unwrap();
        let rat_range = arena
            .call_callable(
                range_fn,
                &[Value::int(0), Value::int(1)],
                &[(step_key, quarter)],
            )
            .unwrap();
        assert_eq!(arena.format_value(rat_range), "[0, 1/4, 1/2, 3/4, 1]");
        assert_eq!(Value::builtin(BuiltinId::SIN), sin_fn);
    }
}
