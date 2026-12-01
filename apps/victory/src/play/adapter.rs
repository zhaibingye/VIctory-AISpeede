//! Pre-download hints, not a replacement for slIsFeatureSupported. Use the
//! same default D3D12 adapter as host.rs, not the first display or WMI GPU.
use super::Nvidia;
use windows::Win32::Graphics::{
    Direct3D::D3D_FEATURE_LEVEL_12_0,
    Direct3D12::{D3D12CreateDevice, ID3D12Device},
    Dxgi::{
        CreateDXGIFactory1, DXGI_ADAPTER_FLAG_REMOTE, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIAdapter1,
        IDXGIFactory4,
    },
};

pub(super) fn probe() -> Nvidia {
    // SAFETY: temporary owned COM objects, queried on this thread. No SDK,
    // queue, swap chain or game resources are involved in this probe.
    let description = || unsafe {
        let mut device: Option<ID3D12Device> = None;
        D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).ok()?;
        let factory: IDXGIFactory4 = CreateDXGIFactory1().ok()?;
        let adapter: IDXGIAdapter1 = factory.EnumAdapterByLuid(device?.GetAdapterLuid()).ok()?;
        adapter.GetDesc1().ok()
    };
    let Some(desc) = description() else {
        return Nvidia::default();
    };
    let end = desc
        .Description
        .iter()
        .position(|&w| w == 0)
        .unwrap_or(desc.Description.len());
    classify(
        desc.VendorId,
        desc.Flags,
        &String::from_utf16_lossy(&desc.Description[..end]),
    )
}

// Workstation names and trademark separators follow upstream-nvidia
// v2026.11.30.03 (e1251c31). Never infer a generation from the model
// number alone: Quadro RTX 5000 is Turing, not a GeForce 50-series.
fn classify(vendor: u32, flags: u32, name: &str) -> Nvidia {
    let none = Nvidia::default();
    let sr = Nvidia {
        dlss: true,
        framegen: false,
    };
    if vendor != 0x10de
        || flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 | DXGI_ADAPTER_FLAG_REMOTE.0) as u32 != 0
    {
        return none;
    }
    let ascii: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                ' '
            }
        })
        .collect();
    let name = ascii.replace(" TM ", " ").replace(" R ", " ");
    let words: Vec<_> = name.split_ascii_whitespace().collect();
    let Some(i) = words.iter().position(|w| {
        *w == "RTX"
            || w.strip_prefix("RTX")
                .is_some_and(|s| s.starts_with(|c: char| c.is_ascii_digit()))
    }) else {
        return none;
    };
    if words[i + 1..]
        .iter()
        .any(|w| matches!(*w, "ADA" | "BLACKWELL"))
    {
        return Nvidia::ALL;
    }
    if words.contains(&"QUADRO") || words.contains(&"TITAN") {
        return sr;
    }
    let model = &words[i][3..];
    let model = if model.is_empty() {
        words.get(i + 1).copied().unwrap_or("")
    } else {
        model
    };
    if model
        .strip_prefix('A')
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    {
        return sr;
    }
    if !words.contains(&"GEFORCE") || model.len() != 4 {
        return none;
    }
    match model.parse::<u32>().ok().map(|n| n / 100) {
        Some(20 | 30) => sr,
        Some(40 | 50) => Nvidia::ALL,
        _ => none,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_eligibility_is_per_feature_on_the_render_adapter() {
        let sr = Nvidia {
            dlss: true,
            framegen: false,
        };
        for (name, expected) in [
            ("NVIDIA GeForce RTX™ 3080 Ti", sr),
            ("NVIDIA GeForce RTX 2060 SUPER", sr),
            ("NVIDIA GeForce RTX(TM) 4070 Laptop GPU", Nvidia::ALL),
            ("NVIDIA GeForce RTX5060", Nvidia::ALL),
            ("NVIDIA GeForce RTX\u{200b}5080", Nvidia::ALL),
            ("Quadro RTX 5000", sr),
            ("NVIDIA RTX A4500", sr),
            ("NVIDIA TITAN RTX", sr),
            ("NVIDIA RTX 2000 Ada Generation", Nvidia::ALL),
            ("NVIDIA RTX PRO 6000 Blackwell", Nvidia::ALL),
            ("NVIDIA GeForce GTX 1080", Nvidia::default()),
            ("NVIDIA adapter", Nvidia::default()),
            ("NVIDIA RTX Unknown", Nvidia::default()),
        ] {
            assert_eq!(classify(0x10de, 0, name), expected, "{name}");
        }
        let name = "NVIDIA GeForce RTX 5090";
        assert_eq!(classify(0x1002, 0, name), Nvidia::default());
        assert_eq!(
            classify(0x10de, DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32, name),
            Nvidia::default()
        );
        assert_eq!(
            classify(0x10de, DXGI_ADAPTER_FLAG_REMOTE.0 as u32, name),
            Nvidia::default()
        );
    }
}
