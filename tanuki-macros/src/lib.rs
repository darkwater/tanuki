//! Derive macros for Tanuki. Use them through the `tanuki` crate, which also
//! provides the runtime paths (`::tanuki::...`) the generated code refers to.

mod interface;

use heck::ToKebabCase;
use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::{
    Attribute, DeriveInput, Error, Fields, FieldsNamed, Ident, LitStr, Result, Type, ext::IdentExt,
    parse_macro_input,
};

/// Derives `tanuki::Data`: the mapping between a Rust type and `Value`, plus
/// its `Type` description.
///
/// - `struct S { a: T }` is a map; a one-field tuple struct is transparent; a
///   unit struct is `Null`.
/// - Enum variants are named in kebab-case: `Pressed` is `"pressed"`,
///   `Level(u8)` is `{"level": 5}`, `Long { millis: u32 }` is
///   `{"long": {"millis": 800}}`.
/// - `#[data(default)]` on a field: when missing, decode `Default::default()`.
///
/// Tuple structs and variants with two or more fields, generics and unions
/// are compile errors.
#[proc_macro_derive(Data, attributes(data))]
pub fn derive_data(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    expand(&input)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

fn expand(input: &DeriveInput) -> Result<TokenStream2> {
    if !input.generics.params.is_empty() || input.generics.where_clause.is_some() {
        return Err(Error::new_spanned(
            &input.generics,
            "deriving `Data` on generic types is not supported",
        ));
    }
    reject_data_attrs(&input.attrs, "containers")?;

    let ident = &input.ident;
    let name = ident.unraw().to_string();
    let Body {
        to_value,
        from_value,
        describe,
    } = match &input.data {
        syn::Data::Struct(data) => struct_body(&name, &data.fields)?,
        syn::Data::Enum(data) => enum_body(&name, data)?,
        syn::Data::Union(data) => {
            return Err(Error::new_spanned(
                data.union_token,
                "deriving `Data` on unions is not supported",
            ));
        }
    };

    Ok(quote! {
        #[automatically_derived]
        impl ::tanuki::Data for #ident {
            fn to_value(&self) -> ::tanuki::Value {
                #to_value
            }

            fn from_value(
                value: ::tanuki::Value,
            ) -> ::core::result::Result<Self, ::tanuki::DataError> {
                #from_value
            }

            fn describe() -> ::tanuki::Type {
                #describe
            }
        }
    })
}

/// The bodies of the three `Data` methods.
struct Body {
    to_value: TokenStream2,
    from_value: TokenStream2,
    describe: TokenStream2,
}

/// A field of a braced struct or struct variant. `ident` is the user's token,
/// reused so that goto-definition keeps working; `key` is its name as a string
/// literal with the same span.
struct Named<'a> {
    ident: &'a Ident,
    key: LitStr,
    ty: &'a Type,
    default: bool,
}

fn named_fields(fields: &FieldsNamed) -> Result<Vec<Named<'_>>> {
    fields
        .named
        .iter()
        .map(|field| {
            let ident = field.ident.as_ref().expect("named field");
            Ok(Named {
                ident,
                key: LitStr::new(&ident.unraw().to_string(), ident.span()),
                ty: &field.ty,
                default: parse_field_attrs(&field.attrs)?,
            })
        })
        .collect()
}

/// Whether the field is `#[data(default)]`.
fn parse_field_attrs(attrs: &[Attribute]) -> Result<bool> {
    let mut default = false;
    for attr in attrs.iter().filter(|attr| attr.path().is_ident("data")) {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("default") {
                default = true;
                Ok(())
            } else {
                Err(meta.error("unknown `data` attribute; expected `default`"))
            }
        })?;
    }
    Ok(default)
}

fn reject_data_attrs(attrs: &[Attribute], on: &str) -> Result<()> {
    match attrs.iter().find(|attr| attr.path().is_ident("data")) {
        Some(attr) => Err(Error::new_spanned(
            attr,
            format!(
                "`#[data(..)]` is only supported on fields of braced structs and variants, not on {on}"
            ),
        )),
        None => Ok(()),
    }
}

/// `to_value` entries, e.g. `("a", Data::to_value(&self.a))`; `access` makes
/// the expression for a field.
fn entries(fields: &[Named<'_>], access: impl Fn(&Ident) -> TokenStream2) -> TokenStream2 {
    let entries = fields.iter().map(|field| {
        let key = &field.key;
        let access = access(field.ident);
        quote! { (#key, ::tanuki::Data::to_value(#access)) }
    });
    quote! { ::tanuki::__private::map([#(#entries),*]) }
}

/// Struct literal fields reading from `map`: `a: field(&mut map, "a")?`.
fn field_inits(fields: &[Named<'_>]) -> TokenStream2 {
    let inits = fields.iter().map(|field| {
        let (ident, key) = (field.ident, &field.key);
        let read = if field.default {
            quote! { field_or_default }
        } else {
            quote! { field }
        };
        quote! { #ident: ::tanuki::__private::#read(&mut map, #key)? }
    });
    quote! { #(#inits),* }
}

/// `let mut map = into_map(value)?;`, without the `mut` when nothing reads it.
fn open_map(fields: &[Named<'_>], value: TokenStream2) -> TokenStream2 {
    if fields.is_empty() {
        quote! { let _ = ::tanuki::__private::into_map(#value)?; }
    } else {
        quote! { let mut map = ::tanuki::__private::into_map(#value)?; }
    }
}

/// `[field_desc::<T>("a", false), ..]`
fn field_descs(fields: &[Named<'_>]) -> TokenStream2 {
    let descs = fields.iter().map(|field| {
        let (key, ty, default) = (&field.key, field.ty, field.default);
        quote! { ::tanuki::__private::field_desc::<#ty>(#key, #default) }
    });
    quote! { [#(#descs),*] }
}

fn struct_body(name: &str, fields: &Fields) -> Result<Body> {
    match fields {
        Fields::Named(fields) => {
            let fields = named_fields(fields)?;
            let open = open_map(&fields, quote! { value });
            let inits = field_inits(&fields);
            let descs = field_descs(&fields);
            Ok(Body {
                to_value: entries(&fields, |ident| quote! { &self.#ident }),
                from_value: quote! {
                    #open
                    ::core::result::Result::Ok(Self { #inits })
                },
                describe: quote! { ::tanuki::__private::struct_type(#name, #descs) },
            })
        }
        Fields::Unnamed(fields) if fields.unnamed.len() == 1 => {
            let field = &fields.unnamed[0];
            reject_data_attrs(&field.attrs, "newtype fields")?;
            let ty = &field.ty;
            Ok(Body {
                to_value: quote! { ::tanuki::Data::to_value(&self.0) },
                from_value: quote! {
                    ::core::result::Result::Ok(Self(::tanuki::Data::from_value(value)?))
                },
                describe: quote! { <#ty as ::tanuki::Data>::describe() },
            })
        }
        Fields::Unnamed(fields) => Err(tuple_error(fields, "tuple structs")),
        Fields::Unit => Ok(Body {
            to_value: quote! { ::tanuki::Value::Null },
            from_value: quote! {
                ::tanuki::__private::expect_null(value)?;
                ::core::result::Result::Ok(Self)
            },
            describe: quote! { ::tanuki::Type::Unit },
        }),
    }
}

fn tuple_error(fields: &syn::FieldsUnnamed, what: &str) -> Error {
    Error::new_spanned(
        fields,
        format!("{what} need exactly one field to derive `Data`; use a braced struct instead"),
    )
}

fn enum_body(name: &str, data: &syn::DataEnum) -> Result<Body> {
    let mut to_arms = Vec::new();
    let mut unit_arms = Vec::new();
    let mut payload_arms = Vec::new();
    let mut variant_descs = Vec::new();

    let mut names = Vec::new();
    for variant in &data.variants {
        reject_data_attrs(&variant.attrs, "variants")?;
        let ident = &variant.ident;
        let kebab = ident.unraw().to_string().to_kebab_case();
        if names.contains(&kebab) {
            return Err(Error::new_spanned(
                ident,
                format!("another variant is also named \"{kebab}\" on the wire"),
            ));
        }
        let key = LitStr::new(&kebab, ident.span());
        names.push(kebab);

        let payload = match &variant.fields {
            Fields::Unit => {
                to_arms.push(quote! {
                    Self::#ident => ::tanuki::__private::unit_variant(#key)
                });
                unit_arms.push(quote! { #key => ::core::result::Result::Ok(Self::#ident) });
                quote! { ::tanuki::Payload::Unit }
            }
            Fields::Unnamed(fields) if fields.unnamed.len() == 1 => {
                let field = &fields.unnamed[0];
                reject_data_attrs(&field.attrs, "newtype fields")?;
                let ty = &field.ty;
                to_arms.push(quote! {
                    Self::#ident(inner) => ::tanuki::__private::variant(
                        #key,
                        ::tanuki::Data::to_value(inner),
                    )
                });
                payload_arms.push(quote! {
                    #key => ::tanuki::__private::in_variant(#key, || {
                        ::core::result::Result::Ok(Self::#ident(
                            ::tanuki::Data::from_value(payload)?,
                        ))
                    })
                });
                quote! { ::tanuki::Payload::Newtype(<#ty as ::tanuki::Data>::describe()) }
            }
            Fields::Unnamed(fields) => return Err(tuple_error(fields, "tuple variants")),
            Fields::Named(fields) => {
                let fields = named_fields(fields)?;
                let idents = fields.iter().map(|field| field.ident);
                let entries = entries(&fields, |ident| quote! { #ident });
                to_arms.push(quote! {
                    Self::#ident { #(#idents),* } => {
                        ::tanuki::__private::variant(#key, #entries)
                    }
                });
                let open = open_map(&fields, quote! { payload });
                let inits = field_inits(&fields);
                payload_arms.push(quote! {
                    #key => ::tanuki::__private::in_variant(#key, || {
                        #open
                        ::core::result::Result::Ok(Self::#ident { #inits })
                    })
                });
                let descs = field_descs(&fields);
                quote! { ::tanuki::Payload::Struct(::tanuki::__private::fields(#descs)) }
            }
        };
        variant_descs.push(quote! { ::tanuki::__private::variant_desc(#key, #payload) });
    }

    // `match *self {}` is the only form that accepts an empty enum.
    let to_value = if to_arms.is_empty() {
        quote! { match *self {} }
    } else {
        quote! { match self { #(#to_arms),* } }
    };
    let payload_binding = if payload_arms.is_empty() {
        quote! { _ }
    } else {
        quote! { payload }
    };
    let from_value = quote! {
        match value {
            ::tanuki::Value::String(name) => match name.as_str() {
                #(#unit_arms,)*
                _ => ::core::result::Result::Err(::tanuki::__private::unknown_variant(name)),
            },
            ::tanuki::Value::Map(map) => {
                let (name, #payload_binding) = ::tanuki::__private::single_entry(map)?;
                match name.as_str() {
                    #(#payload_arms,)*
                    _ => ::core::result::Result::Err(::tanuki::__private::unknown_variant(name)),
                }
            }
            other => ::core::result::Result::Err(::tanuki::__private::expected_enum(&other)),
        }
    };

    Ok(Body {
        to_value,
        from_value,
        describe: quote! { ::tanuki::__private::enum_type(#name, [#(#variant_descs),*]) },
    })
}

/// Declares an interface from an inline module holding a `Properties` struct,
/// an optional `Event` enum and an optional `Methods` trait of `async fn`s
/// with `&self`. See the spec's "Interfaces".
///
/// The module gets the derives, an `Interface` marker, a `Proxy` and the impls
/// of `Interface`, `Properties`, `Serve` and `Callable`.
#[proc_macro_attribute]
pub fn interface(attr: TokenStream, item: TokenStream) -> TokenStream {
    interface::expand(attr.into(), item.into()).into()
}
