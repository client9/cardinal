//! First-class built-in callables (`Value::Builtin(BuiltinId)`) for Cardinal v0.4 (`SPEC.md` §3.1 & §4.3).
//!
//! Unifies elementary math heads (`sin`, `cos`, `exp`, `ln`), structural inspectors/mutators,
//! eager list/tensor generators & combinators (`range`, `tabulate`, `map`, `filter`, `fold`, ...),
//! and bounded rewriting (`subst`, `rewrite`, ...) under `DagArena::call_callable` so strict unary
//! pipes (`x | sin | exp`), `_`-desugared closures (`expr | subst(_, ^t => 0.5)`), and higher-order
//! combinators (`map(xs, sin)`) work without special cases.

use crate::rewrite::{
    rewrite_bottom_up, rewrite_fixpoint, rewrite_once, rewrite_top_down, RewriteBudget,
    RewriteError,
};
use crate::tensor::check_list_len;
use crate::{DagArena, Domain, EvalError, HeadId, KeyId, Value};

/// Compact `Copy` identifier for a built-in function or symbolic constructor (`Value::Builtin`).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct BuiltinId(pub u16);

impl BuiltinId {
    // --- Algebraic & Relational Heads ---
    pub const ADD: Self = Self(1);
    pub const SUB: Self = Self(2);
    pub const MUL: Self = Self(3);
    pub const DIV: Self = Self(4);
    pub const POW: Self = Self(5);
    pub const NEG: Self = Self(6);
    pub const EQ: Self = Self(7);
    pub const NE: Self = Self(8);
    pub const LT: Self = Self(9);
    pub const LE: Self = Self(10);
    pub const GT: Self = Self(11);
    pub const GE: Self = Self(12);

    // --- Elementary Math & Numeric Intrinsics ---
    pub const SIN: Self = Self(13);
    pub const COS: Self = Self(14);
    pub const EXP: Self = Self(15);
    pub const LN: Self = Self(16);
    pub const CHOP: Self = Self(17);
    pub const ABS: Self = Self(18);
    pub const SQRT: Self = Self(19);

    // --- List / Tensor Generators & Shape Builders ---
    pub const RANGE: Self = Self(20);
    pub const LINSPACE: Self = Self(21);
    pub const LOGSPACE: Self = Self(22);
    pub const TABULATE: Self = Self(23);
    pub const FILL: Self = Self(24);
    pub const ZEROS: Self = Self(25);
    pub const ONES: Self = Self(26);
    pub const EYE: Self = Self(27);
    pub const DIAG: Self = Self(28);
    pub const SYM_VEC: Self = Self(29);
    pub const SYM_MAT: Self = Self(30);

    // --- Structural Inspection, Updates & Restructuring ---
    pub const LEN: Self = Self(40);
    pub const SHAPE: Self = Self(41);
    pub const HEAD: Self = Self(42);
    pub const ARGS: Self = Self(43);
    pub const KWARGS: Self = Self(44);
    pub const WITH_HEAD: Self = Self(45);
    pub const SYMBOLS: Self = Self(46);
    pub const PART: Self = Self(47);
    pub const SET_PART: Self = Self(48);
    pub const UPDATE_PART: Self = Self(49);
    pub const FLATTEN: Self = Self(50);
    pub const FLATTEN_HEAD: Self = Self(51);
    pub const RESHAPE: Self = Self(52);
    pub const TRANSPOSE: Self = Self(53);
    pub const PERMUTE_AXES: Self = Self(54);
    pub const CHUNK: Self = Self(55);

    // --- Higher-Order & Iterative Combinators ---
    pub const ZIP: Self = Self(60);
    pub const ZIP_WITH: Self = Self(61);
    pub const OUTER: Self = Self(62);
    pub const MAP: Self = Self(63);
    pub const MAP_ELEMENTS: Self = Self(64);
    pub const FILTER: Self = Self(65);
    pub const FOLD: Self = Self(66);
    pub const SCAN: Self = Self(67);
    pub const NEST: Self = Self(68);
    pub const NEST_LIST: Self = Self(69);
    pub const NEST_WHILE: Self = Self(70);
    pub const COLLECT: Self = Self(71);

    // --- Substitution & Bounded Rewriting ---
    pub const SUBST: Self = Self(80);
    pub const REWRITE: Self = Self(81);
    pub const REWRITE_ONCE: Self = Self(82);
    pub const REWRITE_BOTTOM_UP: Self = Self(83);
    pub const REWRITE_TOP_DOWN: Self = Self(84);
    pub const REWRITE_FIXPOINT: Self = Self(85);

    // --- Branching, Float Evaluation & Domain/Type Predicates ---
    pub const PIECEWISE: Self = Self(90);
    pub const EVAL_F64: Self = Self(91);
    pub const IS_NUMBER: Self = Self(92);
    pub const IS_INTEGER: Self = Self(93);
    pub const IS_RATIONAL: Self = Self(95);
    pub const IS_FLOAT: Self = Self(96);
    pub const IS_SYM: Self = Self(97);
    pub const IS_POSITIVE: Self = Self(98);
    pub const IS_REAL: Self = Self(99);
    pub const CONTAINS: Self = Self(100);
    pub const FREE_OF: Self = Self(101);

    // --- Stage 5 Elementary Math Intrinsics & Arbitrary-Precision (`BigFloat`) ---
    pub const TAN: Self = Self(110);
    pub const ASIN: Self = Self(111);
    pub const ACOS: Self = Self(112);
    pub const ATAN: Self = Self(113);
    pub const ATAN2: Self = Self(114);
    pub const SINH: Self = Self(115);
    pub const COSH: Self = Self(116);
    pub const TANH: Self = Self(117);
    pub const ASINH: Self = Self(118);
    pub const ACOSH: Self = Self(119);
    pub const ATANH: Self = Self(120);
    pub const CBRT: Self = Self(121);
    pub const AGM: Self = Self(122);
    pub const BF: Self = Self(123);
    pub const EVAL_BF: Self = Self(124);
    pub const PREC_BITS: Self = Self(125);
    pub const FLOOR: Self = Self(126);
    pub const CEIL: Self = Self(127);
    pub const TRUNC: Self = Self(128);
    pub const ROUND: Self = Self(129);
    pub const MOD: Self = Self(130);
    pub const REM: Self = Self(131);
    pub const REAL_DIGITS: Self = Self(132);
    pub const FROM_DIGITS: Self = Self(133);
    pub const RATIONAL: Self = Self(134);

    // --- Unified `List` & `Str` Sequence Builtins, Structural Heads & Forms ---
    pub const FIRST: Self = Self(140);
    pub const LAST: Self = Self(141);
    pub const REST: Self = Self(142);
    pub const TAKE: Self = Self(143);
    pub const DROP: Self = Self(144);
    pub const REVERSE: Self = Self(145);
    pub const JOIN: Self = Self(146);
    pub const PAD_LEFT: Self = Self(147);
    pub const PAD_RIGHT: Self = Self(148);
    pub const SPLIT: Self = Self(149);
    pub const TO_STR: Self = Self(150);
    pub const CHARS: Self = Self(151);
    pub const BYTES: Self = Self(152);
    pub const FROM_BYTES: Self = Self(153);
    pub const TRIM: Self = Self(154);
    pub const IS_STR: Self = Self(155);
    pub const IS_LIST: Self = Self(156);
    pub const LIST: Self = Self(157);
    pub const INDEX: Self = Self(158);
    pub const INPUT_FORM: Self = Self(159);
    pub const FULL_FORM: Self = Self(160);

    /// All standard library builtins registered in Cardinal's default lexical prelude.
    pub const ALL: &'static [Self] = &[
        Self::ADD,
        Self::SUB,
        Self::MUL,
        Self::DIV,
        Self::POW,
        Self::NEG,
        Self::RATIONAL,
        Self::EQ,
        Self::NE,
        Self::LT,
        Self::LE,
        Self::GT,
        Self::GE,
        Self::SIN,
        Self::COS,
        Self::EXP,
        Self::LN,
        Self::CHOP,
        Self::ABS,
        Self::SQRT,
        Self::RANGE,
        Self::LINSPACE,
        Self::LOGSPACE,
        Self::TABULATE,
        Self::FILL,
        Self::ZEROS,
        Self::ONES,
        Self::EYE,
        Self::DIAG,
        Self::SYM_VEC,
        Self::SYM_MAT,
        Self::LEN,
        Self::SHAPE,
        Self::HEAD,
        Self::ARGS,
        Self::KWARGS,
        Self::WITH_HEAD,
        Self::SYMBOLS,
        Self::PART,
        Self::SET_PART,
        Self::UPDATE_PART,
        Self::FLATTEN,
        Self::FLATTEN_HEAD,
        Self::RESHAPE,
        Self::TRANSPOSE,
        Self::PERMUTE_AXES,
        Self::CHUNK,
        Self::ZIP,
        Self::ZIP_WITH,
        Self::OUTER,
        Self::MAP,
        Self::MAP_ELEMENTS,
        Self::FILTER,
        Self::FOLD,
        Self::SCAN,
        Self::NEST,
        Self::NEST_LIST,
        Self::NEST_WHILE,
        Self::COLLECT,
        Self::SUBST,
        Self::REWRITE,
        Self::REWRITE_ONCE,
        Self::REWRITE_BOTTOM_UP,
        Self::REWRITE_TOP_DOWN,
        Self::REWRITE_FIXPOINT,
        Self::PIECEWISE,
        Self::EVAL_F64,
        Self::IS_NUMBER,
        Self::IS_INTEGER,
        Self::IS_RATIONAL,
        Self::IS_FLOAT,
        Self::IS_SYM,
        Self::IS_POSITIVE,
        Self::IS_REAL,
        Self::CONTAINS,
        Self::FREE_OF,
        Self::TAN,
        Self::ASIN,
        Self::ACOS,
        Self::ATAN,
        Self::ATAN2,
        Self::SINH,
        Self::COSH,
        Self::TANH,
        Self::ASINH,
        Self::ACOSH,
        Self::ATANH,
        Self::CBRT,
        Self::AGM,
        Self::BF,
        Self::EVAL_BF,
        Self::PREC_BITS,
        Self::FLOOR,
        Self::CEIL,
        Self::TRUNC,
        Self::ROUND,
        Self::MOD,
        Self::REM,
        Self::REAL_DIGITS,
        Self::FROM_DIGITS,
        Self::FIRST,
        Self::LAST,
        Self::REST,
        Self::TAKE,
        Self::DROP,
        Self::REVERSE,
        Self::JOIN,
        Self::PAD_LEFT,
        Self::PAD_RIGHT,
        Self::SPLIT,
        Self::TO_STR,
        Self::CHARS,
        Self::BYTES,
        Self::FROM_BYTES,
        Self::TRIM,
        Self::IS_STR,
        Self::IS_LIST,
        Self::LIST,
        Self::INDEX,
        Self::INPUT_FORM,
        Self::FULL_FORM,
    ];

    /// Canonical surface identifier of this builtin.
    pub const fn name(self) -> &'static str {
        match self {
            Self::ADD => "Add",
            Self::SUB => "Subtract",
            Self::MUL => "Multiply",
            Self::DIV => "Divide",
            Self::POW => "Power",
            Self::NEG => "Negate",
            Self::RATIONAL => "Rational",
            Self::EQ => "Equal",
            Self::NE => "Unequal",
            Self::LT => "Less",
            Self::LE => "LessEqual",
            Self::GT => "Greater",
            Self::GE => "GreaterEqual",
            Self::SIN => "Sin",
            Self::COS => "Cos",
            Self::EXP => "Exp",
            Self::LN => "Ln",
            Self::CHOP => "Chop",
            Self::ABS => "Abs",
            Self::SQRT => "Sqrt",
            Self::RANGE => "Range",
            Self::LINSPACE => "LinearSpace",
            Self::LOGSPACE => "LogSpace",
            Self::TABULATE => "Tabulate",
            Self::FILL => "Fill",
            Self::ZEROS => "Zeros",
            Self::ONES => "Ones",
            Self::EYE => "IdentityMatrix",
            Self::DIAG => "Diagonal",
            Self::SYM_VEC => "SymbolVector",
            Self::SYM_MAT => "SymbolMatrix",
            Self::LEN => "Length",
            Self::SHAPE => "Shape",
            Self::HEAD => "Head",
            Self::ARGS => "Arguments",
            Self::KWARGS => "KeywordArguments",
            Self::WITH_HEAD => "WithHead",
            Self::SYMBOLS => "Symbols",
            Self::PART => "Part",
            Self::SET_PART => "SetPart",
            Self::UPDATE_PART => "UpdatePart",
            Self::FLATTEN => "Flatten",
            Self::FLATTEN_HEAD => "FlattenHead",
            Self::RESHAPE => "Reshape",
            Self::TRANSPOSE => "Transpose",
            Self::PERMUTE_AXES => "PermuteAxes",
            Self::CHUNK => "Chunk",
            Self::ZIP => "Zip",
            Self::ZIP_WITH => "ZipWith",
            Self::OUTER => "Outer",
            Self::MAP => "Map",
            Self::MAP_ELEMENTS => "MapElements",
            Self::FILTER => "Filter",
            Self::FOLD => "Fold",
            Self::SCAN => "Scan",
            Self::NEST => "Nest",
            Self::NEST_LIST => "NestList",
            Self::NEST_WHILE => "NestWhile",
            Self::COLLECT => "Collect",
            Self::SUBST => "Substitute",
            Self::REWRITE => "Rewrite",
            Self::REWRITE_ONCE => "RewriteOnce",
            Self::REWRITE_BOTTOM_UP => "RewriteBottomUp",
            Self::REWRITE_TOP_DOWN => "RewriteTopDown",
            Self::REWRITE_FIXPOINT => "RewriteFixpoint",
            Self::PIECEWISE => "Piecewise",
            Self::EVAL_F64 => "EvaluateFloat64",
            Self::IS_NUMBER => "IsNumber",
            Self::IS_INTEGER => "IsInteger",
            Self::IS_RATIONAL => "IsRational",
            Self::IS_FLOAT => "IsFloat",
            Self::IS_SYM => "IsSymbol",
            Self::IS_POSITIVE => "IsPositive",
            Self::IS_REAL => "IsReal",
            Self::CONTAINS => "Contains",
            Self::FREE_OF => "FreeOf",
            Self::TAN => "Tan",
            Self::ASIN => "ArcSin",
            Self::ACOS => "ArcCos",
            Self::ATAN => "ArcTan",
            Self::ATAN2 => "ArcTan2",
            Self::SINH => "Sinh",
            Self::COSH => "Cosh",
            Self::TANH => "Tanh",
            Self::ASINH => "ArcSinh",
            Self::ACOSH => "ArcCosh",
            Self::ATANH => "ArcTanh",
            Self::CBRT => "CubeRoot",
            Self::AGM => "Agm",
            Self::BF => "BigFloat",
            Self::EVAL_BF => "EvaluateBigFloat",
            Self::PREC_BITS => "PrecisionBits",
            Self::FLOOR => "Floor",
            Self::CEIL => "Ceiling",
            Self::TRUNC => "Truncate",
            Self::ROUND => "Round",
            Self::MOD => "Mod",
            Self::REM => "Remainder",
            Self::REAL_DIGITS => "RealDigits",
            Self::FROM_DIGITS => "FromDigits",
            Self::FIRST => "First",
            Self::LAST => "Last",
            Self::REST => "Rest",
            Self::TAKE => "Take",
            Self::DROP => "Drop",
            Self::REVERSE => "Reverse",
            Self::JOIN => "Join",
            Self::PAD_LEFT => "PadLeft",
            Self::PAD_RIGHT => "PadRight",
            Self::SPLIT => "Split",
            Self::TO_STR => "ToString",
            Self::CHARS => "Characters",
            Self::BYTES => "Bytes",
            Self::FROM_BYTES => "FromBytes",
            Self::TRIM => "Trim",
            Self::IS_STR => "IsString",
            Self::IS_LIST => "IsList",
            Self::LIST => "List",
            Self::INDEX => "Index",
            Self::INPUT_FORM => "InputForm",
            Self::FULL_FORM => "FullForm",
            _ => "<builtin>",
        }
    }

    /// Resolves a standard prelude identifier to its `BuiltinId`.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "Add" => Some(Self::ADD),
            "Subtract" => Some(Self::SUB),
            "Multiply" => Some(Self::MUL),
            "Divide" => Some(Self::DIV),
            "Power" => Some(Self::POW),
            "Negate" => Some(Self::NEG),
            "Rational" => Some(Self::RATIONAL),
            "Equal" => Some(Self::EQ),
            "Unequal" => Some(Self::NE),
            "Less" => Some(Self::LT),
            "LessEqual" => Some(Self::LE),
            "Greater" => Some(Self::GT),
            "GreaterEqual" => Some(Self::GE),
            "Sin" => Some(Self::SIN),
            "Cos" => Some(Self::COS),
            "Exp" => Some(Self::EXP),
            "Ln" => Some(Self::LN),
            "Chop" => Some(Self::CHOP),
            "Abs" => Some(Self::ABS),
            "Sqrt" => Some(Self::SQRT),
            "Range" => Some(Self::RANGE),
            "LinearSpace" => Some(Self::LINSPACE),
            "LogSpace" => Some(Self::LOGSPACE),
            "Tabulate" => Some(Self::TABULATE),
            "Fill" => Some(Self::FILL),
            "Zeros" => Some(Self::ZEROS),
            "Ones" => Some(Self::ONES),
            "IdentityMatrix" => Some(Self::EYE),
            "Diagonal" => Some(Self::DIAG),
            "SymbolVector" => Some(Self::SYM_VEC),
            "SymbolMatrix" => Some(Self::SYM_MAT),
            "Length" => Some(Self::LEN),
            "Shape" => Some(Self::SHAPE),
            "Head" => Some(Self::HEAD),
            "Arguments" => Some(Self::ARGS),
            "KeywordArguments" => Some(Self::KWARGS),
            "WithHead" => Some(Self::WITH_HEAD),
            "Symbols" => Some(Self::SYMBOLS),
            "Part" => Some(Self::PART),
            "SetPart" => Some(Self::SET_PART),
            "UpdatePart" => Some(Self::UPDATE_PART),
            "Flatten" => Some(Self::FLATTEN),
            "FlattenHead" => Some(Self::FLATTEN_HEAD),
            "Reshape" => Some(Self::RESHAPE),
            "Transpose" => Some(Self::TRANSPOSE),
            "PermuteAxes" => Some(Self::PERMUTE_AXES),
            "Chunk" => Some(Self::CHUNK),
            "Zip" => Some(Self::ZIP),
            "ZipWith" => Some(Self::ZIP_WITH),
            "Outer" => Some(Self::OUTER),
            "Map" => Some(Self::MAP),
            "MapElements" => Some(Self::MAP_ELEMENTS),
            "Filter" => Some(Self::FILTER),
            "Fold" => Some(Self::FOLD),
            "Scan" => Some(Self::SCAN),
            "Nest" => Some(Self::NEST),
            "NestList" => Some(Self::NEST_LIST),
            "NestWhile" => Some(Self::NEST_WHILE),
            "Collect" => Some(Self::COLLECT),
            "Substitute" => Some(Self::SUBST),
            "Rewrite" => Some(Self::REWRITE),
            "RewriteOnce" => Some(Self::REWRITE_ONCE),
            "RewriteBottomUp" => Some(Self::REWRITE_BOTTOM_UP),
            "RewriteTopDown" => Some(Self::REWRITE_TOP_DOWN),
            "RewriteFixpoint" => Some(Self::REWRITE_FIXPOINT),
            "Piecewise" => Some(Self::PIECEWISE),
            "EvaluateFloat64" => Some(Self::EVAL_F64),
            "IsNumber" => Some(Self::IS_NUMBER),
            "IsInteger" => Some(Self::IS_INTEGER),
            "IsRational" => Some(Self::IS_RATIONAL),
            "IsFloat" => Some(Self::IS_FLOAT),
            "IsSymbol" => Some(Self::IS_SYM),
            "IsPositive" => Some(Self::IS_POSITIVE),
            "IsReal" => Some(Self::IS_REAL),
            "Contains" => Some(Self::CONTAINS),
            "FreeOf" => Some(Self::FREE_OF),
            "Tan" => Some(Self::TAN),
            "ArcSin" => Some(Self::ASIN),
            "ArcCos" => Some(Self::ACOS),
            "ArcTan" => Some(Self::ATAN),
            "ArcTan2" => Some(Self::ATAN2),
            "Sinh" => Some(Self::SINH),
            "Cosh" => Some(Self::COSH),
            "Tanh" => Some(Self::TANH),
            "ArcSinh" => Some(Self::ASINH),
            "ArcCosh" => Some(Self::ACOSH),
            "ArcTanh" => Some(Self::ATANH),
            "CubeRoot" => Some(Self::CBRT),
            "Agm" => Some(Self::AGM),
            "BigFloat" => Some(Self::BF),
            "EvaluateBigFloat" => Some(Self::EVAL_BF),
            "PrecisionBits" => Some(Self::PREC_BITS),
            "Floor" => Some(Self::FLOOR),
            "Ceiling" => Some(Self::CEIL),
            "Truncate" => Some(Self::TRUNC),
            "Round" => Some(Self::ROUND),
            "Mod" => Some(Self::MOD),
            "Remainder" => Some(Self::REM),
            "RealDigits" => Some(Self::REAL_DIGITS),
            "FromDigits" => Some(Self::FROM_DIGITS),
            "First" => Some(Self::FIRST),
            "Last" => Some(Self::LAST),
            "Rest" => Some(Self::REST),
            "Take" => Some(Self::TAKE),
            "Drop" => Some(Self::DROP),
            "Reverse" => Some(Self::REVERSE),
            "Join" => Some(Self::JOIN),
            "PadLeft" => Some(Self::PAD_LEFT),
            "PadRight" => Some(Self::PAD_RIGHT),
            "Split" => Some(Self::SPLIT),
            "ToString" => Some(Self::TO_STR),
            "Characters" => Some(Self::CHARS),
            "Bytes" => Some(Self::BYTES),
            "FromBytes" => Some(Self::FROM_BYTES),
            "Trim" => Some(Self::TRIM),
            "IsString" => Some(Self::IS_STR),
            "IsList" => Some(Self::IS_LIST),
            "List" => Some(Self::LIST),
            "Index" => Some(Self::INDEX),
            "InputForm" => Some(Self::INPUT_FORM),
            "FullForm" => Some(Self::FULL_FORM),
            _ => None,
        }
    }

    /// Returns the corresponding `HeadId` if this builtin directly represents an expression head.
    pub const fn head_id(self) -> Option<HeadId> {
        match self {
            Self::ADD => Some(HeadId::ADD),
            Self::MUL => Some(HeadId::MUL),
            Self::POW => Some(HeadId::POW),
            Self::EQ => Some(HeadId::EQ),
            Self::NE => Some(HeadId::NE),
            Self::LT => Some(HeadId::LT),
            Self::LE => Some(HeadId::LE),
            Self::GT => Some(HeadId::GT),
            Self::GE => Some(HeadId::GE),
            Self::SIN => Some(HeadId::SIN),
            Self::COS => Some(HeadId::COS),
            Self::TAN => Some(HeadId::TAN),
            Self::ASIN => Some(HeadId::ASIN),
            Self::ACOS => Some(HeadId::ACOS),
            Self::ATAN => Some(HeadId::ATAN),
            Self::ATAN2 => Some(HeadId::ATAN2),
            Self::SINH => Some(HeadId::SINH),
            Self::COSH => Some(HeadId::COSH),
            Self::TANH => Some(HeadId::TANH),
            Self::ASINH => Some(HeadId::ASINH),
            Self::ACOSH => Some(HeadId::ACOSH),
            Self::ATANH => Some(HeadId::ATANH),
            Self::EXP => Some(HeadId::EXP),
            Self::LN => Some(HeadId::LN),
            Self::CBRT => Some(HeadId::CBRT),
            Self::AGM => Some(HeadId::AGM),
            Self::FLOOR => Some(HeadId::FLOOR),
            Self::CEIL => Some(HeadId::CEIL),
            Self::TRUNC => Some(HeadId::TRUNC),
            Self::ROUND => Some(HeadId::ROUND),
            Self::MOD => Some(HeadId::MOD),
            Self::REM => Some(HeadId::REM),
            Self::ABS => Some(HeadId::ABS),
            Self::RANGE => Some(HeadId::RANGE),
            Self::PIECEWISE => Some(HeadId::PIECEWISE),
            Self::LIST => Some(HeadId::LIST),
            Self::INDEX => Some(HeadId::INDEX),
            _ => None,
        }
    }

    /// Inverse mapping from built-in `HeadId` to `BuiltinId` when applicable.
    pub const fn from_head_id(head: HeadId) -> Option<Self> {
        match head {
            HeadId::ADD => Some(Self::ADD),
            HeadId::MUL => Some(Self::MUL),
            HeadId::POW => Some(Self::POW),
            HeadId::EQ => Some(Self::EQ),
            HeadId::NE => Some(Self::NE),
            HeadId::LT => Some(Self::LT),
            HeadId::LE => Some(Self::LE),
            HeadId::GT => Some(Self::GT),
            HeadId::GE => Some(Self::GE),
            HeadId::SIN => Some(Self::SIN),
            HeadId::COS => Some(Self::COS),
            HeadId::TAN => Some(Self::TAN),
            HeadId::ASIN => Some(Self::ASIN),
            HeadId::ACOS => Some(Self::ACOS),
            HeadId::ATAN => Some(Self::ATAN),
            HeadId::ATAN2 => Some(Self::ATAN2),
            HeadId::SINH => Some(Self::SINH),
            HeadId::COSH => Some(Self::COSH),
            HeadId::TANH => Some(Self::TANH),
            HeadId::ASINH => Some(Self::ASINH),
            HeadId::ACOSH => Some(Self::ACOSH),
            HeadId::ATANH => Some(Self::ATANH),
            HeadId::EXP => Some(Self::EXP),
            HeadId::LN => Some(Self::LN),
            HeadId::CBRT => Some(Self::CBRT),
            HeadId::AGM => Some(Self::AGM),
            HeadId::FLOOR => Some(Self::FLOOR),
            HeadId::CEIL => Some(Self::CEIL),
            HeadId::TRUNC => Some(Self::TRUNC),
            HeadId::ROUND => Some(Self::ROUND),
            HeadId::MOD => Some(Self::MOD),
            HeadId::REM => Some(Self::REM),
            HeadId::ABS => Some(Self::ABS),
            HeadId::RANGE => Some(Self::RANGE),
            HeadId::PIECEWISE => Some(Self::PIECEWISE),
            HeadId::LIST => Some(Self::LIST),
            HeadId::INDEX => Some(Self::INDEX),
            _ => None,
        }
    }
}

// ============================================================================
// Argument Extraction & Validation Helpers
// ============================================================================

fn reject_all_kwargs(arena: &DagArena, kw_args: &[(KeyId, Value)]) -> Result<(), EvalError> {
    if let Some(&(k, _)) = kw_args.first() {
        return Err(EvalError::UnknownKeywordArg {
            key: arena.resolve_key(k).to_string(),
        });
    }
    Ok(())
}

fn check_pos_arity(
    name: &'static str,
    pos_args: &[Value],
    min: usize,
    max: Option<usize>,
) -> Result<(), EvalError> {
    let found = pos_args.len();
    if found < min || max.is_some_and(|m| found > m) {
        return Err(EvalError::ArityMismatch {
            callable: name.to_string(),
            expected_min: min,
            expected_max: max,
            found,
        });
    }
    Ok(())
}

/// Extracts a single optional parameter (bindable either positionally at `opt_pos_idx` or via `kw_name`).
fn extract_single_opt_arg(
    arena: &DagArena,
    fn_name: &'static str,
    pos_args: &[Value],
    kw_args: &[(KeyId, Value)],
    req_pos: usize,
    kw_name: &'static str,
) -> Result<Option<Value>, EvalError> {
    for &(k, _) in kw_args {
        if arena.resolve_key(k) != kw_name {
            return Err(EvalError::UnknownKeywordArg {
                key: arena.resolve_key(k).to_string(),
            });
        }
    }
    let kw_val = kw_args.first().map(|&(_, v)| v);
    let max_pos = req_pos + 1;
    let found = pos_args.len();
    if found < req_pos || found > max_pos || (found == max_pos && kw_val.is_some()) {
        return Err(EvalError::ArityMismatch {
            callable: fn_name.to_string(),
            expected_min: req_pos,
            expected_max: Some(max_pos),
            found,
        });
    }
    if found == max_pos {
        Ok(Some(pos_args[req_pos]))
    } else {
        Ok(kw_val)
    }
}

fn expect_nonneg_usize(val: Value, err_msg: &'static str) -> Result<usize, EvalError> {
    match val {
        Value::Int(n) if n >= 0 => Ok(n as usize),
        Value::Int(_) => Err(EvalError::DomainError(err_msg)),
        _ => Err(EvalError::TypeError(err_msg)),
    }
}

fn expect_shape_arg(arena: &DagArena, val: Value, fn_name: &'static str) -> Result<Vec<usize>, EvalError> {
    match val {
        Value::Int(n) => {
            if n < 0 {
                return Err(EvalError::DomainError("shape dimension must be >= 0"));
            }
            Ok(vec![n as usize])
        }
        Value::List(lid) => {
            let raw = arena.extract_1d_index_vec(lid)?;
            if raw.is_empty() {
                return Err(EvalError::DomainError("shape list must be non-empty"));
            }
            let mut out = Vec::with_capacity(raw.len());
            for d in raw {
                if d < 0 {
                    return Err(EvalError::DomainError("shape dimensions must be >= 0"));
                }
                out.push(d as usize);
            }
            Ok(out)
        }
        _ => Err(EvalError::TypeError(match fn_name {
            "Reshape" => "`Reshape` shape must be an integer length or 1D integer list",
            _ => "shape argument must be a non-negative integer or 1D integer list",
        })),
    }
}

fn expect_path_arg(arena: &DagArena, val: Value) -> Result<Vec<i64>, EvalError> {
    match val {
        Value::Int(i) => Ok(vec![i]),
        Value::List(lid) => arena.extract_1d_index_vec(lid),
        _ => Err(EvalError::TypeError(
            "part path must be a 1-based integer index or list of integers",
        )),
    }
}

fn expect_head_arg(arena: &mut DagArena, val: Value) -> Result<HeadId, EvalError> {
    match val {
        Value::Builtin(bid) => bid.head_id().ok_or(EvalError::TypeError(
            "builtin does not correspond to a symbolic expression head",
        )),
        Value::Str(sid) => {
            let s = arena.resolve_str(sid).to_string();
            Ok(resolve_or_intern_head_name(arena, &s))
        }
        Value::Sym(sym_id) => {
            Ok(arena.sym_head(sym_id))
        }
        _ => Err(EvalError::TypeError(
            "head argument must be a builtin head, string, or symbol",
        )),
    }
}

fn resolve_or_intern_head_name(arena: &mut DagArena, name: &str) -> HeadId {
    if let Some(bid) = BuiltinId::from_name(name) {
        if let Some(hid) = bid.head_id() {
            return hid;
        }
    }
    match name {
        "Pi" => HeadId::PI,
        other => arena.intern_head(other),
    }
}

fn expect_pos_u64(arena: &DagArena, val: Value, err_msg: &'static str) -> Result<u64, EvalError> {
    match val {
        Value::Int(n) if n > 0 => Ok(n as u64),
        Value::Int(_) => Err(EvalError::DomainError(err_msg)),
        Value::BigInt(id) => {
            if !arena.bigint_val(id).is_positive() {
                return Err(EvalError::DomainError(err_msg));
            }
            arena
                .bigint_val(id)
                .try_to_usize()
                .and_then(|u| u64::try_from(u).ok())
                .ok_or(EvalError::DomainError(
                    "requested precision exceeds maximum supported limit",
                ))
        }
        _ => Err(EvalError::TypeError(err_msg)),
    }
}

/// Extracts target bit precision for `bf(x, ...)` and `eval_bf(expr, ...)` (`SPEC.md` §4.4):
/// Supports `f(x)` (`DEFAULT_BF_BITS`), `f(x, bits)`, `f(x, bits: b)`, or `f(x, digits: d)`.
fn extract_bf_prec_arg(
    arena: &DagArena,
    fn_name: &'static str,
    pos_args: &[Value],
    kw_args: &[(KeyId, Value)],
) -> Result<u64, EvalError> {
    let found = pos_args.len();
    if found == 0 || found > 2 {
        return Err(EvalError::ArityMismatch {
            callable: fn_name.to_string(),
            expected_min: 1,
            expected_max: Some(2),
            found,
        });
    }
    if found == 2 && !kw_args.is_empty() {
        return Err(EvalError::ArityMismatch {
            callable: fn_name.to_string(),
            expected_min: 1,
            expected_max: Some(1),
            found,
        });
    }

    let mut bits_opt: Option<u64> = None;
    let mut digits_opt: Option<u64> = None;
    for &(k, v) in kw_args {
        match arena.resolve_key(k) {
            "bits" => {
                let b = expect_pos_u64(arena, v, "`bits` precision must be an integer >= 2")?;
                bits_opt = Some(b);
            }
            "digits" => {
                let d = expect_pos_u64(arena, v, "`digits` precision must be an integer >= 1")?;
                digits_opt = Some(d);
            }
            other => {
                return Err(EvalError::UnknownKeywordArg {
                    key: other.to_string(),
                });
            }
        }
    }

    if bits_opt.is_some() && digits_opt.is_some() {
        return Err(EvalError::DomainError(
            "cannot specify both `bits` and `digits` precision on the same call",
        ));
    }
    if found == 2 {
        let b = expect_pos_u64(
            arena,
            pos_args[1],
            "`bits` precision must be an integer >= 2",
        )?;
        return crate::bignum::validate_prec_bits(b);
    }
    if let Some(b) = bits_opt {
        return crate::bignum::validate_prec_bits(b);
    }
    if let Some(d) = digits_opt {
        return crate::bignum::digits_to_bits(d);
    }
    Ok(crate::DEFAULT_BF_BITS)
}

fn expect_domain_arg(arena: &DagArena, val: Value) -> Result<Domain, EvalError> {
    let s = match val {
        Value::Str(sid) => arena.resolve_str(sid),
        Value::Sym(sym_id) => arena.sym_meta(sym_id).name.as_str(),
        _ => {
            return Err(EvalError::TypeError(
                "domain must be `Complex`, `Real`, `Positive`, or `Integer`",
            ))
        }
    };
    match s {
        "Complex" => Ok(Domain::Complex),
        "Real" => Ok(Domain::Real),
        "Positive" => Ok(Domain::Positive),
        "Integer" => Ok(Domain::Integer),
        _ => Err(EvalError::DomainError(
            "unknown domain (expected `Complex`, `Real`, `Positive`, or `Integer`)",
        )),
    }
}

fn parse_rewrite_budget(
    arena: &DagArena,
    kw_args: &[(KeyId, Value)],
) -> Result<RewriteBudget, EvalError> {
    let mut budget = RewriteBudget::default();
    for &(k, v) in kw_args {
        match arena.resolve_key(k) {
            "maxSteps" => {
                budget.max_steps =
                    expect_nonneg_usize(v, "`maxSteps` must be a non-negative integer")?;
            }
            "maxNodes" => {
                let n = expect_nonneg_usize(v, "`maxNodes` must be a non-negative integer")?;
                budget.max_nodes = u32::try_from(n).unwrap_or(u32::MAX);
            }
            "maxDepth" => {
                let d = expect_nonneg_usize(v, "`maxDepth` must be a non-negative integer")?;
                budget.max_depth = u16::try_from(d).unwrap_or(u16::MAX);
            }
            other => {
                return Err(EvalError::UnknownKeywordArg {
                    key: other.to_string(),
                });
            }
        }
    }
    Ok(budget)
}

fn map_rewrite_err(err: RewriteError) -> EvalError {
    match err {
        RewriteError::Eval(e) => e,
        other => EvalError::RewriteFailed(Box::new(other)),
    }
}

// ============================================================================
// Builtin Dispatch Implementation
// ============================================================================

pub(crate) fn call_builtin_impl(
    arena: &mut DagArena,
    bid: BuiltinId,
    pos_args: &[Value],
    kw_args: &[(KeyId, Value)],
) -> Result<Value, EvalError> {
    let fname = bid.name();
    match bid {
        BuiltinId::ADD => {
            reject_all_kwargs(arena, kw_args)?;
            arena.add_many(pos_args.to_vec())
        }
        BuiltinId::SUB => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(2))?;
            if pos_args.len() == 1 {
                arena.neg(pos_args[0])
            } else {
                arena.sub(pos_args[0], pos_args[1])
            }
        }
        BuiltinId::MUL => {
            reject_all_kwargs(arena, kw_args)?;
            arena.mul_many(pos_args.to_vec())
        }
        BuiltinId::DIV => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 2, Some(2))?;
            arena.div(pos_args[0], pos_args[1])
        }
        BuiltinId::POW => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 2, Some(2))?;
            arena.pow(pos_args[0], pos_args[1])
        }
        BuiltinId::NEG => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.neg(pos_args[0])
        }
        BuiltinId::RATIONAL => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 2, Some(2))?;
            if !pos_args[0].is_exact_integer() || !pos_args[1].is_exact_integer() {
                return Err(EvalError::TypeError(
                    "`Rational` expects two exact integer arguments",
                ));
            }
            arena.div(pos_args[0], pos_args[1])
        }
        BuiltinId::EQ => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 2, Some(2))?;
            arena.eq_rel(pos_args[0], pos_args[1])
        }
        BuiltinId::NE => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 2, Some(2))?;
            arena.ne_rel(pos_args[0], pos_args[1])
        }
        BuiltinId::LT => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 2, Some(2))?;
            arena.lt_rel(pos_args[0], pos_args[1])
        }
        BuiltinId::LE => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 2, Some(2))?;
            arena.le_rel(pos_args[0], pos_args[1])
        }
        BuiltinId::GT => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 2, Some(2))?;
            arena.gt_rel(pos_args[0], pos_args[1])
        }
        BuiltinId::GE => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 2, Some(2))?;
            arena.ge_rel(pos_args[0], pos_args[1])
        }
        BuiltinId::SIN => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.sin(pos_args[0])
        }
        BuiltinId::COS => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.cos(pos_args[0])
        }
        BuiltinId::EXP => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.exp(pos_args[0])
        }
        BuiltinId::LN => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.ln(pos_args[0])
        }
        BuiltinId::ABS => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.abs(pos_args[0])
        }
        BuiltinId::SQRT => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.sqrt(pos_args[0])
        }
        BuiltinId::CBRT => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.cbrt(pos_args[0])
        }
        BuiltinId::TAN => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.tan(pos_args[0])
        }
        BuiltinId::ASIN => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.asin(pos_args[0])
        }
        BuiltinId::ACOS => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.acos(pos_args[0])
        }
        BuiltinId::ATAN => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.atan(pos_args[0])
        }
        BuiltinId::ATAN2 => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 2, Some(2))?;
            arena.atan2(pos_args[0], pos_args[1])
        }
        BuiltinId::SINH => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.sinh(pos_args[0])
        }
        BuiltinId::COSH => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.cosh(pos_args[0])
        }
        BuiltinId::TANH => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.tanh(pos_args[0])
        }
        BuiltinId::ASINH => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.asinh(pos_args[0])
        }
        BuiltinId::ACOSH => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.acosh(pos_args[0])
        }
        BuiltinId::ATANH => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.atanh(pos_args[0])
        }
        BuiltinId::AGM => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 2, Some(2))?;
            arena.agm(pos_args[0], pos_args[1])
        }
        BuiltinId::FLOOR => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.floor(pos_args[0])
        }
        BuiltinId::CEIL => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.ceil(pos_args[0])
        }
        BuiltinId::TRUNC => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.trunc(pos_args[0])
        }
        BuiltinId::ROUND => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.round(pos_args[0])
        }
        BuiltinId::MOD => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 2, Some(2))?;
            arena.mod_op(pos_args[0], pos_args[1])
        }
        BuiltinId::REM => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 2, Some(2))?;
            arena.rem_op(pos_args[0], pos_args[1])
        }
        BuiltinId::REAL_DIGITS => {
            check_pos_arity(fname, pos_args, 1, Some(2))?;
            let mut len_opt: Option<usize> = if pos_args.len() == 2 {
                Some(expect_nonneg_usize(
                    pos_args[1],
                    "`RealDigits` `length` must be a non-negative integer",
                )?)
            } else {
                None
            };
            let mut base: u64 = 10;
            let mut at_opt: Option<i64> = None;

            for &(k, v) in kw_args {
                match arena.resolve_key(k) {
                    "length" => {
                        if pos_args.len() == 2 {
                            return Err(EvalError::ArityMismatch {
                                callable: fname.to_string(),
                                expected_min: 1,
                                expected_max: Some(1),
                                found: 2,
                            });
                        }
                        len_opt = Some(expect_nonneg_usize(
                            v,
                            "`RealDigits` `length` must be a non-negative integer",
                        )?);
                    }
                    "base" => {
                        base = expect_pos_u64(
                            arena,
                            v,
                            "`RealDigits` `base` must be an integer >= 2",
                        )?;
                    }
                    "at" => match v {
                        Value::Int(i) => at_opt = Some(i),
                        Value::BigInt(_) => return Err(EvalError::IntegerOverflow),
                        _ => {
                            return Err(EvalError::TypeError(
                                "`RealDigits` `at` place must be an exact integer",
                            ))
                        }
                    },
                    other => {
                        return Err(EvalError::UnknownKeywordArg {
                            key: other.to_string(),
                        });
                    }
                }
            }
            arena.real_digits(pos_args[0], len_opt, base, at_opt)
        }
        BuiltinId::FROM_DIGITS => {
            let base_val = extract_single_opt_arg(arena, fname, pos_args, kw_args, 1, "base")?;
            let base = match base_val {
                Some(v) => {
                    expect_pos_u64(arena, v, "`FromDigits` `base` must be an integer >= 2")?
                }
                None => 10,
            };
            arena.from_digits(pos_args[0], base)
        }
        BuiltinId::CHOP => {
            let tol_val =
                extract_single_opt_arg(arena, fname, pos_args, kw_args, 1, "tolerance")?;
            match tol_val {
                Some(v) => arena.chop_value(pos_args[0], v),
                None => arena.chop(pos_args[0], 1e-12),
            }
        }
        BuiltinId::RANGE => {
            let step_opt = extract_single_opt_arg(arena, fname, pos_args, kw_args, 2, "step")?;
            let step = step_opt.unwrap_or(Value::Int(1));
            let is_sym = |v: Value| matches!(v, Value::Sym(_) | Value::Expr(_));
            if is_sym(pos_args[0]) || is_sym(pos_args[1]) || is_sym(step) {
                if step_opt.is_none() {
                    arena.range_inclusive(pos_args[0], pos_args[1])
                } else {
                    arena.app(HeadId::RANGE, vec![pos_args[0], pos_args[1], step])
                }
            } else {
                arena.range(pos_args[0], pos_args[1], step)
            }
        }
        BuiltinId::LINSPACE => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 3, Some(3))?;
            let n = expect_nonneg_usize(pos_args[2], "`LinearSpace` count `n` must be a non-negative integer")?;
            arena.linspace(pos_args[0], pos_args[1], n)
        }
        BuiltinId::LOGSPACE => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 3, Some(3))?;
            let n = expect_nonneg_usize(pos_args[2], "`LogSpace` count `n` must be a non-negative integer")?;
            arena.logspace(pos_args[0], pos_args[1], n)
        }
        BuiltinId::TABULATE => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 2, Some(2))?;
            arena.tabulate_callable(pos_args[0], pos_args[1])
        }
        BuiltinId::FILL => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 2, Some(2))?;
            let shape = expect_shape_arg(arena, pos_args[0], fname)?;
            arena.fill(&shape, pos_args[1])
        }
        BuiltinId::ZEROS => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            let shape = expect_shape_arg(arena, pos_args[0], fname)?;
            arena.zeros(&shape)
        }
        BuiltinId::ONES => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            let shape = expect_shape_arg(arena, pos_args[0], fname)?;
            arena.ones(&shape)
        }
        BuiltinId::EYE => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            let n = expect_nonneg_usize(pos_args[0], "`IdentityMatrix` dimension must be a non-negative integer")?;
            arena.eye(n)
        }
        BuiltinId::DIAG => {
            let k_val = extract_single_opt_arg(arena, fname, pos_args, kw_args, 1, "offset")?;
            let k = match k_val {
                Some(Value::Int(i)) => i as isize,
                Some(_) => return Err(EvalError::TypeError("`Diagonal` `offset` must be an integer")),
                None => 0,
            };
            arena.diag(pos_args[0], k)
        }
        BuiltinId::SYM_VEC => {
            let dom_val = extract_single_opt_arg(arena, fname, pos_args, kw_args, 2, "domain")?;
            let Value::Str(sid) = pos_args[0] else {
                return Err(EvalError::TypeError("`SymbolVector` prefix must be a string"));
            };
            let prefix = arena.resolve_str(sid).to_string();
            let n = expect_nonneg_usize(pos_args[1], "`SymbolVector` length must be a non-negative integer")?;
            let domain = match dom_val {
                Some(dv) => expect_domain_arg(arena, dv)?,
                None => Domain::Complex,
            };
            check_list_len(n)?;
            Ok(arena.sym_vec(&prefix, n, domain))
        }
        BuiltinId::SYM_MAT => {
            let dom_val = extract_single_opt_arg(arena, fname, pos_args, kw_args, 2, "domain")?;
            let Value::Str(sid) = pos_args[0] else {
                return Err(EvalError::TypeError("`SymbolMatrix` prefix must be a string"));
            };
            let prefix = arena.resolve_str(sid).to_string();
            let shape = expect_shape_arg(arena, pos_args[1], fname)?;
            if shape.len() != 2 {
                return Err(EvalError::DomainError("`SymbolMatrix` shape must have rank 2 (`[m, n]`)"));
            }
            let domain = match dom_val {
                Some(dv) => expect_domain_arg(arena, dv)?,
                None => Domain::Complex,
            };
            arena.sym_mat(&prefix, [shape[0], shape[1]], domain)
        }
        BuiltinId::LEN => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            match pos_args[0] {
                Value::List(lid) => Ok(Value::Int(arena.list_buffer(lid).len() as i64)),
                Value::Str(sid) => Ok(Value::Int(arena.str_char_len(sid) as i64)),
                _ => Err(EvalError::TypeError("`Length` requires a `List` or `Str`")),
            }
        }
        BuiltinId::SHAPE => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            match pos_args[0] {
                Value::List(lid) => {
                    let dims: Vec<Value> = arena
                        .list_buffer(lid)
                        .shape()
                        .into_iter()
                        .map(|d| Value::Int(d as i64))
                        .collect();
                    Ok(arena.make_list(dims))
                }
                _ => Err(EvalError::TypeError("`Shape` requires a `List`")),
            }
        }
        BuiltinId::HEAD => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            let Some(hid) = arena.value_head(pos_args[0]) else {
                return Err(EvalError::TypeError("`Head` requires an `Expr` or `List`"));
            };
            if let Some(b) = BuiltinId::from_head_id(hid) {
                Ok(Value::Builtin(b))
            } else {
                let hname = arena.head_name(hid).to_string();
                Ok(arena.intern_str(&hname))
            }
        }
        BuiltinId::ARGS => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            match pos_args[0] {
                Value::Expr(eid) => Ok(arena.expr_args_list(eid)),
                Value::List(_) => Ok(pos_args[0]),
                _ => Err(EvalError::TypeError("`Arguments` requires an `Expr` or `List`")),
            }
        }
        BuiltinId::KWARGS => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            match pos_args[0] {
                Value::Expr(eid) => Ok(arena.expr_kwargs_list(eid)),
                Value::List(_) => Ok(arena.make_list(Vec::new())),
                _ => Err(EvalError::TypeError("`KeywordArguments` requires an `Expr` or `List`")),
            }
        }
        BuiltinId::WITH_HEAD => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 2, Some(2))?;
            let hid = expect_head_arg(arena, pos_args[1])?;
            arena.with_head(pos_args[0], hid)
        }
        BuiltinId::SYMBOLS => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            Ok(arena.symbols(pos_args[0]))
        }
        BuiltinId::PART => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 2, Some(2))?;
            let path = expect_path_arg(arena, pos_args[1])?;
            arena.part(pos_args[0], &path)
        }
        BuiltinId::SET_PART => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 3, Some(3))?;
            let path = expect_path_arg(arena, pos_args[1])?;
            arena.set_part(pos_args[0], &path, pos_args[2])
        }
        BuiltinId::UPDATE_PART => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 3, Some(3))?;
            let path = expect_path_arg(arena, pos_args[1])?;
            arena.update_part_callable(pos_args[0], &path, pos_args[2])
        }
        BuiltinId::FLATTEN => {
            let depth_val = extract_single_opt_arg(arena, fname, pos_args, kw_args, 1, "depth")?;
            let max_depth = match depth_val {
                Some(v) => Some(expect_nonneg_usize(
                    v,
                    "`flatten` depth must be a non-negative integer",
                )?),
                None => None,
            };
            arena.flatten(pos_args[0], max_depth)
        }
        BuiltinId::FLATTEN_HEAD => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 2, Some(2))?;
            let hid = expect_head_arg(arena, pos_args[1])?;
            arena.flatten_head(pos_args[0], hid)
        }
        BuiltinId::RESHAPE => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 2, Some(2))?;
            let shape = expect_shape_arg(arena, pos_args[1], fname)?;
            arena.reshape(pos_args[0], &shape)
        }
        BuiltinId::TRANSPOSE => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.transpose(pos_args[0])
        }
        BuiltinId::PERMUTE_AXES => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 2, Some(2))?;
            let axes = expect_shape_arg(arena, pos_args[1], fname)?;
            arena.permute_axes_1based(pos_args[0], &axes)
        }
        BuiltinId::CHUNK => {
            let step_val = extract_single_opt_arg(arena, fname, pos_args, kw_args, 2, "step")?;
            let size = expect_nonneg_usize(pos_args[1], "`chunk` size must be a positive integer")?;
            let step = match step_val {
                Some(sv) => Some(expect_nonneg_usize(
                    sv,
                    "`chunk` step must be a positive integer",
                )?),
                None => None,
            };
            arena.chunk(pos_args[0], size, step)
        }
        BuiltinId::ZIP => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, None)?;
            arena.zip(pos_args)
        }
        BuiltinId::ZIP_WITH => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 3, Some(3))?;
            arena.zip_with_callable(pos_args[0], pos_args[1], pos_args[2])
        }
        BuiltinId::OUTER => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 3, Some(3))?;
            arena.outer_callable(pos_args[0], pos_args[1], pos_args[2])
        }
        BuiltinId::MAP => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 2, Some(2))?;
            arena.map_callable(pos_args[0], pos_args[1])
        }
        BuiltinId::MAP_ELEMENTS => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 2, Some(2))?;
            arena.map_elements_callable(pos_args[0], pos_args[1])
        }
        BuiltinId::FILTER => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 2, Some(2))?;
            arena.filter_callable(pos_args[0], pos_args[1])
        }
        BuiltinId::FOLD => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 3, Some(3))?;
            arena.fold_callable(pos_args[0], pos_args[1], pos_args[2])
        }
        BuiltinId::SCAN => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 3, Some(3))?;
            arena.scan_callable(pos_args[0], pos_args[1], pos_args[2])
        }
        BuiltinId::NEST => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 3, Some(3))?;
            let n = expect_nonneg_usize(pos_args[2], "`Nest` step count `n` must be >= 0")?;
            arena.nest_callable(pos_args[0], pos_args[1], n)
        }
        BuiltinId::NEST_LIST => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 3, Some(3))?;
            let n = expect_nonneg_usize(pos_args[2], "`NestList` step count `n` must be >= 0")?;
            arena.nest_list_callable(pos_args[0], pos_args[1], n)
        }
        BuiltinId::NEST_WHILE => {
            let max_val =
                extract_single_opt_arg(arena, fname, pos_args, kw_args, 3, "maxSteps")?;
            let max_steps = match max_val {
                Some(mv) => {
                    expect_nonneg_usize(mv, "`NestWhile` `maxSteps` must be a non-negative integer")?
                }
                None => 1000,
            };
            arena.nest_while_callable(pos_args[0], pos_args[1], pos_args[2], max_steps)
        }
        BuiltinId::COLLECT => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 2, Some(2))?;
            arena.collect(pos_args[0], pos_args[1])
        }
        BuiltinId::SUBST => {
            // Supports both `subst(expr, [^x => 2, ^y => 5])` and variadic `subst(expr, ^x => 2, ^y => 5)` (`SPEC.md` §2.6).
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 2, None)?;
            let rules_val = if pos_args.len() == 2 {
                pos_args[1]
            } else {
                if !pos_args[1..].iter().all(|v| matches!(v, Value::Rule(_))) {
                    return Err(EvalError::NotCallable);
                }
                arena.make_list(pos_args[1..].to_vec())
            };
            arena.subst(pos_args[0], rules_val).map_err(map_rewrite_err)
        }
        BuiltinId::REWRITE | BuiltinId::REWRITE_FIXPOINT => {
            check_pos_arity(fname, pos_args, 2, Some(2))?;
            let budget = parse_rewrite_budget(arena, kw_args)?;
            rewrite_fixpoint(arena, pos_args[0], pos_args[1], budget).map_err(map_rewrite_err)
        }
        BuiltinId::REWRITE_ONCE => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 2, Some(2))?;
            let out = rewrite_once(arena, pos_args[0], pos_args[1])
                .map_err(map_rewrite_err)?
                .map_or(pos_args[0], |(v, _)| v);
            Ok(out)
        }
        BuiltinId::REWRITE_BOTTOM_UP => {
            check_pos_arity(fname, pos_args, 2, Some(2))?;
            let budget = parse_rewrite_budget(arena, kw_args)?;
            rewrite_bottom_up(arena, pos_args[0], pos_args[1], budget).map_err(map_rewrite_err)
        }
        BuiltinId::REWRITE_TOP_DOWN => {
            check_pos_arity(fname, pos_args, 2, Some(2))?;
            let budget = parse_rewrite_budget(arena, kw_args)?;
            rewrite_top_down(arena, pos_args[0], pos_args[1], budget).map_err(map_rewrite_err)
        }
        BuiltinId::EVAL_F64 => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.eval_f64(pos_args[0])
        }
        BuiltinId::BF => {
            let prec = extract_bf_prec_arg(arena, fname, pos_args, kw_args)?;
            arena.bf_convert(pos_args[0], prec)
        }
        BuiltinId::EVAL_BF => {
            let prec = extract_bf_prec_arg(arena, fname, pos_args, kw_args)?;
            arena.eval_bf(pos_args[0], prec)
        }
        BuiltinId::PREC_BITS => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            let bits = arena.prec_bits(pos_args[0])?;
            Ok(arena.int_from_i128(bits as i128))
        }
        BuiltinId::PIECEWISE => {
            reject_all_kwargs(arena, kw_args)?;
            if pos_args.len() == 1 {
                let Value::List(lid) = pos_args[0] else {
                    return Err(EvalError::TypeError(
                        "`Piecewise` expects a list of `[guard, value]` pairs or `guard => value` branches",
                    ));
                };
                let elems = arena.list_children_values(lid);
                let mut pairs = Vec::with_capacity(elems.len());
                for elem in elems {
                    match elem {
                        Value::List(plid) => {
                            let pair_vals = arena.list_children_values(plid);
                            if pair_vals.len() != 2 {
                                return Err(EvalError::TypeError(
                                    "`Piecewise` list entry must be a 2-element `[guard, value]` pair",
                                ));
                            }
                            pairs.push((pair_vals[0], pair_vals[1]));
                        }
                        _ => {
                            return Err(EvalError::TypeError(
                                "`Piecewise` dynamic list entry must be `[guard, value]`; use `Piecewise([g1 => v1, ...])` for inline rules",
                            ));
                        }
                    }
                }
                arena.piecewise(pairs)
            } else if pos_args.len() >= 2 && pos_args.len().is_multiple_of(2) {
                arena.app(HeadId::PIECEWISE, pos_args.to_vec())
            } else {
                Err(EvalError::ArityMismatch {
                    callable: fname.to_string(),
                    expected_min: 1,
                    expected_max: None,
                    found: pos_args.len(),
                })
            }
        }
        BuiltinId::IS_NUMBER => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            Ok(Value::Bool(pos_args[0].is_number()))
        }
        BuiltinId::IS_INTEGER => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            Ok(Value::Bool(pos_args[0].is_exact_integer()))
        }
        BuiltinId::IS_RATIONAL => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            Ok(Value::Bool(pos_args[0].is_exact_number()))
        }
        BuiltinId::IS_FLOAT => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            Ok(Value::Bool(pos_args[0].is_inexact_float()))
        }
        BuiltinId::IS_SYM => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            Ok(Value::Bool(matches!(pos_args[0], Value::Sym(_))))
        }
        BuiltinId::IS_STR => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            Ok(Value::Bool(matches!(pos_args[0], Value::Str(_))))
        }
        BuiltinId::IS_LIST => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            Ok(Value::Bool(matches!(pos_args[0], Value::List(_))))
        }
        BuiltinId::FIRST => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.seq_first(pos_args[0])
        }
        BuiltinId::LAST => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.seq_last(pos_args[0])
        }
        BuiltinId::REST => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.seq_rest(pos_args[0])
        }
        BuiltinId::TAKE | BuiltinId::DROP => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 2, Some(2))?;
            let n = match pos_args[1] {
                Value::Int(i) => i,
                Value::BigInt(bid) => {
                    if arena.bigint_val(bid).is_negative() {
                        i64::MIN
                    } else {
                        i64::MAX
                    }
                }
                _ => {
                    return Err(EvalError::TypeError(if bid == BuiltinId::TAKE {
                        "`Take` count `n` must be an exact integer"
                    } else {
                        "`Drop` count `n` must be an exact integer"
                    }));
                }
            };
            if bid == BuiltinId::TAKE {
                arena.seq_take(pos_args[0], n)
            } else {
                arena.seq_drop(pos_args[0], n)
            }
        }
        BuiltinId::REVERSE => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.seq_reverse(pos_args[0])
        }
        BuiltinId::JOIN => {
            check_pos_arity(fname, pos_args, 1, None)?;
            let mut sep_opt: Option<Value> = None;
            for &(k, v) in kw_args {
                match arena.resolve_key(k) {
                    "separator" => sep_opt = Some(v),
                    other => {
                        return Err(EvalError::UnknownKeywordArg {
                            key: other.to_string(),
                        });
                    }
                }
            }
            if pos_args.len() == 1 {
                let Value::List(lid) = pos_args[0] else {
                    return Err(EvalError::TypeError(
                        "unary `Join(xs)` expects a `List` of same-head items (or pass 2+ items `Join(a, b, ...)`)",
                    ));
                };
                let items = arena.list_children_values(lid);
                arena.seq_join(&items, sep_opt)
            } else {
                arena.seq_join(pos_args, sep_opt)
            }
        }
        BuiltinId::PAD_LEFT | BuiltinId::PAD_RIGHT => {
            let pad_val =
                extract_single_opt_arg(arena, fname, pos_args, kw_args, 2, "padding")?;
            let width = expect_nonneg_usize(
                pos_args[1],
                "`PadLeft` / `PadRight` `width` must be a non-negative integer",
            )?;
            arena.seq_pad(pos_args[0], width, pad_val, bid == BuiltinId::PAD_LEFT)
        }
        BuiltinId::SPLIT => {
            let sep_val =
                extract_single_opt_arg(arena, fname, pos_args, kw_args, 1, "separator")?;
            arena.seq_split(pos_args[0], sep_val)
        }
        BuiltinId::TO_STR => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.value_to_str(pos_args[0])
        }
        BuiltinId::INPUT_FORM => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            let text = arena.try_format_input_form(pos_args[0])?;
            Ok(arena.intern_str(&text))
        }
        BuiltinId::FULL_FORM => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            let text = arena.try_format_full_form(pos_args[0])?;
            Ok(arena.intern_str(&text))
        }
        BuiltinId::LIST => {
            reject_all_kwargs(arena, kw_args)?;
            Ok(arena.make_list(pos_args.to_vec()))
        }
        BuiltinId::INDEX => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 2, None)?;
            arena.app(HeadId::INDEX, pos_args.to_vec())
        }
        BuiltinId::CHARS => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.str_chars(pos_args[0])
        }
        BuiltinId::BYTES => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.str_bytes(pos_args[0])
        }
        BuiltinId::FROM_BYTES => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.str_from_bytes(pos_args[0])
        }
        BuiltinId::TRIM => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            arena.str_trim(pos_args[0])
        }
        BuiltinId::IS_POSITIVE => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            Ok(Value::Bool(arena.is_known_positive(pos_args[0])))
        }
        BuiltinId::IS_REAL => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 1, Some(1))?;
            Ok(Value::Bool(arena.is_known_real(pos_args[0])))
        }
        BuiltinId::CONTAINS | BuiltinId::FREE_OF => {
            reject_all_kwargs(arena, kw_args)?;
            check_pos_arity(fname, pos_args, 2, Some(2))?;
            let Value::Sym(sid) = pos_args[1] else {
                return Err(EvalError::TypeError(
                    "`Contains` / `FreeOf` second argument must evaluate to a symbol",
                ));
            };
            let has = arena.contains_sym(pos_args[0], sid);
            Ok(Value::Bool(if bid == BuiltinId::FREE_OF {
                !has
            } else {
                has
            }))
        }
        _ => Err(EvalError::NotCallable),
    }
}
