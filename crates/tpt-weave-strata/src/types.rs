//! Classification of Rust types into the zero-copy FFI type registry.

use quote::ToTokens;
use serde::{Deserialize, Serialize};
use std::fmt;
use syn::{GenericArgument, PathArguments, ReturnType, Type};

/// Primitive scalars that cross the boundary by value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scalar {
    Bool,
    I8,
    I16,
    I32,
    I64,
    Isize,
    U8,
    U16,
    U32,
    U64,
    Usize,
    F32,
    F64,
}

impl Scalar {
    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "bool" => Scalar::Bool,
            "i8" => Scalar::I8,
            "i16" => Scalar::I16,
            "i32" => Scalar::I32,
            "i64" => Scalar::I64,
            "isize" => Scalar::Isize,
            "u8" => Scalar::U8,
            "u16" => Scalar::U16,
            "u32" => Scalar::U32,
            "u64" => Scalar::U64,
            "usize" => Scalar::Usize,
            "f32" => Scalar::F32,
            "f64" => Scalar::F64,
            _ => return None,
        })
    }

    /// Rust spelling, as used in generated shims.
    pub fn rust_name(self) -> &'static str {
        match self {
            Scalar::Bool => "bool",
            Scalar::I8 => "i8",
            Scalar::I16 => "i16",
            Scalar::I32 => "i32",
            Scalar::I64 => "i64",
            Scalar::Isize => "isize",
            Scalar::U8 => "u8",
            Scalar::U16 => "u16",
            Scalar::U32 => "u32",
            Scalar::U64 => "u64",
            Scalar::Usize => "usize",
            Scalar::F32 => "f32",
            Scalar::F64 => "f64",
        }
    }

    /// C spelling, as used in the generated header (`<stdint.h>`, `<stdbool.h>`).
    pub fn c_name(self) -> &'static str {
        match self {
            Scalar::Bool => "bool",
            Scalar::I8 => "int8_t",
            Scalar::I16 => "int16_t",
            Scalar::I32 => "int32_t",
            Scalar::I64 => "int64_t",
            Scalar::Isize => "intptr_t",
            Scalar::U8 => "uint8_t",
            Scalar::U16 => "uint16_t",
            Scalar::U32 => "uint32_t",
            Scalar::U64 => "uint64_t",
            Scalar::Usize => "size_t",
            Scalar::F32 => "float",
            Scalar::F64 => "double",
        }
    }
}

/// A type that is allowed to cross the tpt-weave boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FfiType {
    /// `()` (return only).
    Unit,
    /// A by-value scalar.
    Scalar(Scalar),
    /// `&str`: borrowed UTF-8, passed as pointer + length (input only).
    StrRef,
    /// `&[u8]`: borrowed bytes, passed as pointer + length (input only).
    BytesRef,
    /// [`StrataBuffer`](crate::StrataBuffer): a zero-copy view (input and output).
    StrataBuffer,
}

impl FfiType {
    /// Whether the type is valid as a parameter.
    pub fn is_input(self) -> bool {
        !matches!(self, FfiType::Unit)
    }
}

/// Why a type was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViolationKind {
    /// An owning or heap-allocating type such as `String` or `Vec<T>`.
    OwningType,
    /// A serializing or otherwise non-FFI-safe type (`serde_json::Value`, `HashMap`, ...).
    SerializingType,
    /// A mutable borrow, which would let the callee write through the boundary.
    MutableBorrow,
    /// A borrow returned from the function; the borrow would outlive the call.
    BorrowedReturn,
    /// Generic parameters: every export must be monomorphic.
    Generic,
    /// Anything else not in the registry.
    Unsupported,
}

/// A rejected type with an explanation suitable for diagnostics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation {
    pub kind: ViolationKind,
    /// The offending type, rendered as Rust tokens.
    pub type_text: String,
    pub message: String,
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Violation {}

const OWNING: &[&str] = &[
    "String", "Vec", "Box", "Rc", "Arc", "Cow", "PathBuf", "OsString", "CString", "VecDeque",
];

const SERIALIZING: &[&str] = &[
    "Option", "HashMap", "BTreeMap", "HashSet", "BTreeSet", "Value",
];

/// Classifies a parameter type.
pub fn classify_param(ty: &Type) -> Result<FfiType, Violation> {
    classify(ty, false)
}

/// Classifies a return type (`()` is allowed).
pub fn classify_return(ret: &ReturnType) -> Result<FfiType, Violation> {
    match ret {
        ReturnType::Default => Ok(FfiType::Unit),
        ReturnType::Type(_, ty) => classify(ty, true),
    }
}

/// Classifies a type that is not known to be a parameter or a return value.
/// Returns the input rules, which are the stricter of the two.
pub fn classify_type(ty: &Type) -> Result<FfiType, Violation> {
    classify(ty, false)
}

fn violation(kind: ViolationKind, ty: &Type, message: String) -> Violation {
    Violation {
        kind,
        type_text: ty.to_token_stream().to_string(),
        message,
    }
}

fn classify(ty: &Type, is_return: bool) -> Result<FfiType, Violation> {
    match ty {
        Type::Paren(paren) => classify(&paren.elem, is_return),
        Type::Group(group) => classify(&group.elem, is_return),
        Type::Tuple(tuple) if tuple.elems.is_empty() => {
            if is_return {
                Ok(FfiType::Unit)
            } else {
                Err(violation(
                    ViolationKind::Unsupported,
                    ty,
                    "`()` is not a parameter type".to_string(),
                ))
            }
        }
        Type::Reference(reference) => {
            let text = ty.to_token_stream().to_string();
            if reference.mutability.is_some() {
                return Err(violation(
                    ViolationKind::MutableBorrow,
                    ty,
                    format!("`{text}`: mutable borrows cannot cross the boundary"),
                ));
            }
            if is_return {
                return Err(violation(
                    ViolationKind::BorrowedReturn,
                    ty,
                    format!(
                        "`{text}`: returning a borrow outlives the call; return a StrataBuffer"
                    ),
                ));
            }
            match reference.elem.as_ref() {
                Type::Path(path) if path.qself.is_none() && is_simple_name(path, "str") => {
                    Ok(FfiType::StrRef)
                }
                Type::Slice(slice) if is_simple_type_name(&slice.elem, "u8") => {
                    Ok(FfiType::BytesRef)
                }
                _ => Err(violation(
                    ViolationKind::Unsupported,
                    ty,
                    format!("`{text}`: only `&str`, `&[u8]` and StrataBuffer are FFI-safe"),
                )),
            }
        }
        Type::Path(path) => {
            if path.qself.is_some() {
                return Err(violation(
                    ViolationKind::Unsupported,
                    ty,
                    "qualified paths are not FFI-safe".to_string(),
                ));
            }
            let Some(segment) = path.path.segments.last() else {
                return Err(violation(
                    ViolationKind::Unsupported,
                    ty,
                    "empty type path".to_string(),
                ));
            };
            let name = segment.ident.to_string();
            let has_args = !matches!(segment.arguments, PathArguments::None);
            if !has_args {
                if let Some(scalar) = Scalar::from_name(&name) {
                    return Ok(FfiType::Scalar(scalar));
                }
                if name == "StrataBuffer" {
                    return Ok(FfiType::StrataBuffer);
                }
            }
            let text = ty.to_token_stream().to_string();
            if OWNING.contains(&name.as_str()) {
                return Err(violation(
                    ViolationKind::OwningType,
                    ty,
                    format!(
                        "`{text}` owns or copies its data; use `&str`, `&[u8]` or StrataBuffer"
                    ),
                ));
            }
            if SERIALIZING.contains(&name.as_str()) || contains_type_arg(segment) {
                return Err(violation(
                    ViolationKind::SerializingType,
                    ty,
                    format!("`{text}` is not zero-copy compatible"),
                ));
            }
            Err(violation(
                ViolationKind::Unsupported,
                ty,
                format!("`{text}` is not in the FFI type registry"),
            ))
        }
        _ => Err(violation(
            ViolationKind::Unsupported,
            ty,
            format!("`{}` is not in the FFI type registry", ty.to_token_stream()),
        )),
    }
}

fn contains_type_arg(segment: &syn::PathSegment) -> bool {
    match &segment.arguments {
        PathArguments::AngleBracketed(args) => args
            .args
            .iter()
            .any(|arg| matches!(arg, GenericArgument::Type(_))),
        _ => false,
    }
}

fn is_simple_name(path: &syn::TypePath, name: &str) -> bool {
    path.path.segments.len() == 1
        && path.path.segments[0].ident == name
        && matches!(path.path.segments[0].arguments, PathArguments::None)
}

fn is_simple_type_name(ty: &Type, name: &str) -> bool {
    matches!(ty, Type::Path(path) if path.qself.is_none() && is_simple_name(path, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn param(text: &str) -> Result<FfiType, Violation> {
        classify_param(&syn::parse_str::<Type>(text).unwrap())
    }

    fn ret(text: &str) -> Result<FfiType, Violation> {
        let ty = syn::parse_str::<Type>(text).unwrap();
        classify_return(&ReturnType::Type(Default::default(), Box::new(ty)))
    }

    #[test]
    fn accepts_scalars_borrows_and_buffers() {
        assert_eq!(param("u32"), Ok(FfiType::Scalar(Scalar::U32)));
        assert_eq!(param("&str"), Ok(FfiType::StrRef));
        assert_eq!(param("&[u8]"), Ok(FfiType::BytesRef));
        assert_eq!(param("StrataBuffer"), Ok(FfiType::StrataBuffer));
        assert_eq!(param("tpt_strata::StrataBuffer"), Ok(FfiType::StrataBuffer));
        assert_eq!(ret("()"), Ok(FfiType::Unit));
    }

    #[test]
    fn rejects_owning_types_with_guidance() {
        let violation = param("String").unwrap_err();
        assert_eq!(violation.kind, ViolationKind::OwningType);
        assert!(violation.message.contains("&str"));
        assert_eq!(
            param("Vec<u8>").unwrap_err().kind,
            ViolationKind::OwningType
        );
        assert_eq!(
            param("Box<u8>").unwrap_err().kind,
            ViolationKind::OwningType
        );
    }

    #[test]
    fn rejects_serializing_and_mutable_types() {
        assert_eq!(
            param("HashMap<String, u8>").unwrap_err().kind,
            ViolationKind::SerializingType
        );
        assert_eq!(
            param("Option<u8>").unwrap_err().kind,
            ViolationKind::SerializingType
        );
        assert_eq!(
            param("&mut [u8]").unwrap_err().kind,
            ViolationKind::MutableBorrow
        );
        assert_eq!(
            param("&String").unwrap_err().kind,
            ViolationKind::Unsupported
        );
    }

    #[test]
    fn rejects_borrowed_returns_and_raw_pointers() {
        assert_eq!(ret("&str").unwrap_err().kind, ViolationKind::BorrowedReturn);
        assert_eq!(
            ret("&[u8]").unwrap_err().kind,
            ViolationKind::BorrowedReturn
        );
        assert_eq!(
            param("*const u8").unwrap_err().kind,
            ViolationKind::Unsupported
        );
    }
}
