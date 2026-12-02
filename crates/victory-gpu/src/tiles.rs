//! Caller-only bridge for retired levels-on-demand. Remove with the matching
//! host, draw and descriptor hooks, then remove this module from lib.rs.

use std::sync::atomic::AtomicU64;
use windows::Win32::Graphics::Direct3D12::D3D12_SHADER_RESOURCE_VIEW_DESC;

pub(crate) static STATS: [AtomicU64; 11] = [const { AtomicU64::new(0) }; 11];

pub(crate) fn show_from(_desc: &mut D3D12_SHADER_RESOURCE_VIEW_DESC, _first: u32, _levels: u32) {}

pub(crate) fn status() {}
