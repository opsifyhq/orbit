//! Fixtures of the API suite, one module per thing a test stands on. Every test
//! module reaches all of them through `use super::*`.

mod app;
mod github;
mod gitlab;
mod http;
mod oidc;
mod postgres;
mod work;

pub(crate) use app::*;
pub(crate) use github::*;
pub(crate) use gitlab::*;
pub(crate) use http::*;
pub(crate) use oidc::*;
pub(crate) use postgres::*;
pub(crate) use work::*;
