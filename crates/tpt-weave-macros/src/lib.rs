//! `#[weave_export(...)]` — opt a free function into the tpt-weave ecosystem.
//!
//! The macro validates the function against the FFI type registry at compile
//! time (`tpt-weave-strata`), leaves the function unchanged, and emits a
//! `TPT_WEAVE_EXPORT_<NAME>` constant with its metadata for runtime
//! registration. `tpt-weave bindgen` reads the same attribute from the source.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};
use syn::{FnArg, ItemFn, parse_macro_input};
use tpt_weave_strata::{ExportAttr, classify_param, classify_return};

#[proc_macro_attribute]
pub fn weave_export(attr: TokenStream, item: TokenStream) -> TokenStream {
    let attr = parse_macro_input!(attr as ExportAttr);
    let func = parse_macro_input!(item as ItemFn);
    expand(attr, func).into()
}

fn expand(attr: ExportAttr, func: ItemFn) -> TokenStream2 {
    let mut errors: Vec<syn::Error> = Vec::new();

    if !func.sig.generics.params.is_empty() {
        errors.push(syn::Error::new_spanned(
            &func.sig.generics,
            "weave_export functions must not be generic",
        ));
    }
    if func.sig.asyncness.is_some() || func.sig.unsafety.is_some() {
        errors.push(syn::Error::new_spanned(
            &func.sig,
            "weave_export functions must be plain `fn` (not async or unsafe)",
        ));
    }
    for input in &func.sig.inputs {
        match input {
            FnArg::Receiver(receiver) => errors.push(syn::Error::new_spanned(
                receiver,
                "weave_export functions must be free functions, not methods",
            )),
            FnArg::Typed(pat) => {
                if let Err(violation) = classify_param(&pat.ty) {
                    errors.push(syn::Error::new_spanned(&pat.ty, violation.message));
                }
            }
        }
    }
    if let Err(violation) = classify_return(&func.sig.output) {
        errors.push(syn::Error::new_spanned(&func.sig.output, violation.message));
    }

    if !errors.is_empty() {
        let compile_errors = errors.iter().map(syn::Error::to_compile_error);
        return quote! {
            #(#compile_errors)*
            #func
        };
    }

    let name = func.sig.ident.to_string();
    let const_ident = format_ident!("TPT_WEAVE_EXPORT_{}", name.to_uppercase());
    let vis = &func.vis;
    let domain = &attr.domain;
    let capability = &attr.capability;
    let description = &attr.description;
    let requires = option_tokens(attr.requires.as_deref());
    let ensures = option_tokens(attr.ensures.as_deref());

    quote! {
        #func

        #[doc(hidden)]
        #vis const #const_ident: ::tpt_weave_strata::ExportMeta = ::tpt_weave_strata::ExportMeta {
            name: #name,
            domain: #domain,
            capability: #capability,
            description: #description,
            requires: #requires,
            ensures: #ensures,
        };
    }
}

fn option_tokens(value: Option<&str>) -> TokenStream2 {
    match value {
        Some(text) => quote!(::core::option::Option::Some(#text)),
        None => quote!(::core::option::Option::None),
    }
}
