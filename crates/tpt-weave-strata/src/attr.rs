//! The `#[weave_export(...)]` attribute and its runtime metadata.

use syn::parse::{Parse, ParseStream};
use syn::{Ident, LitStr, Token};

/// Parsed arguments of `#[weave_export(...)]`.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ExportAttr {
    /// Ecosystem domain, e.g. `geo`. Required; lowercase identifier.
    pub domain: String,
    /// Capability name within the domain, e.g. `load_cog`. Required.
    pub capability: String,
    pub description: String,
    /// Pre-condition expression (see `tpt-weave-verify`).
    pub requires: Option<String>,
    /// Post-condition expression (see `tpt-weave-verify`).
    pub ensures: Option<String>,
}

impl ExportAttr {
    /// The capability a client must hold to call the export: `domain:capability`.
    pub fn required_capability(&self) -> String {
        format!("{}:{}", self.domain, self.capability)
    }
}

/// Whether `s` is a lowercase snake-case identifier (`[a-z][a-z0-9_]*`).
pub fn is_valid_ident(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

impl Parse for ExportAttr {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let mut attr = ExportAttr::default();
        let mut seen: Vec<String> = Vec::new();
        while !input.is_empty() {
            let key: Ident = input.parse()?;
            let name = key.to_string();
            if seen.contains(&name) {
                return Err(syn::Error::new(key.span(), format!("duplicate `{name}`")));
            }
            input.parse::<Token![=]>()?;
            let value: LitStr = input.parse().map_err(|_| {
                syn::Error::new(key.span(), format!("`{name}` must be a string literal"))
            })?;
            let text = value.value();
            match name.as_str() {
                "domain" => attr.domain = text,
                "capability" => attr.capability = text,
                "description" => attr.description = text,
                "requires" => attr.requires = Some(text),
                "ensures" => attr.ensures = Some(text),
                other => {
                    return Err(syn::Error::new(
                        key.span(),
                        format!(
                            "unknown weave_export argument `{other}`; expected domain, \
                             capability, description, requires or ensures"
                        ),
                    ));
                }
            }
            seen.push(name);
            if input.is_empty() {
                break;
            }
            input.parse::<Token![,]>()?;
        }
        for (field, value) in [("domain", &attr.domain), ("capability", &attr.capability)] {
            if value.is_empty() {
                return Err(input.error(format!("weave_export requires `{field} = \"...\"`")));
            }
            if !is_valid_ident(value) {
                return Err(input.error(format!(
                    "`{field}` must be a lowercase identifier such as `geo` or `load_cog`, got `{value}`"
                )));
            }
        }
        Ok(attr)
    }
}

/// Runtime metadata emitted by `#[weave_export]` as a `TPT_WEAVE_EXPORT_<NAME>` constant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExportMeta {
    /// Rust function name.
    pub name: &'static str,
    pub domain: &'static str,
    pub capability: &'static str,
    pub description: &'static str,
    pub requires: Option<&'static str>,
    pub ensures: Option<&'static str>,
}

impl ExportMeta {
    /// MCP tool name, `domain_name` (spec §6: `geo_load_cog`).
    pub fn tool_name(&self) -> String {
        format!("{}_{}", self.domain, self.name)
    }

    /// The capability a client must hold, `domain:capability`.
    pub fn required_capability(&self) -> String {
        format!("{}:{}", self.domain, self.capability)
    }

    /// The C symbol name, `tpt_domain_name`.
    pub fn c_symbol(&self) -> String {
        format!("tpt_{}_{}", self.domain, self.name)
    }
}
