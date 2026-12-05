// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::process::Stdio;
use std::str::FromStr;

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use termcolor::{ColorChoice, StandardStream};

use crate::cmd::write_err;
use crate::protocol::ios::{DeviceKind, IosApp};

pub fn query_device_kind(device_id: &str) -> Result<DeviceKind> {
    const BOOT_STATE_BOOTED: &str = "booted";
    const REALITY_PHYSICAL: &str = "physical";
    const REALITY_SIMULATOR: &str = "simulator";

    if device_id == "booted" {
        // "booted" is a special device we can pass to simctl to interact
        // with the currently running simulator. However, `devicectl info`
        // won't resolve "booted" to a simulator and will instead return an
        // error.
        return Ok(DeviceKind::Simulator);
    }

    require_devicectl()?;

    let output = IosApp::xcrun()
        .args([
            "devicectl",
            "device",
            "info",
            "details",
            "-q",
            "-j",
            "-",
            "--device",
            device_id,
        ])
        .stderr(Stdio::null())
        .output()?;

    if !output.status.success() {
        report_devicectl_error(
            "devicectl",
            &format!("Could not query information about device {device_id}"),
            &output.stdout,
        )?;
    }

    let details = serde_json::from_slice::<DeviceCtlRsp<DeviceCtlDeviceDetails>>(&output.stdout)
        .with_context(|| {
            format!(
                "Could not get information about device {} from devicectl",
                device_id
            )
        })?
        .result;

    if details.device_properties.boot_state != BOOT_STATE_BOOTED {
        bail!("Device {} is not booted", device_id);
    }

    match &*details.hardware_properties.reality {
        REALITY_PHYSICAL => Ok(DeviceKind::Physical),
        REALITY_SIMULATOR => Ok(DeviceKind::Simulator),
        _ => Err(anyhow!(
            "Unknown device reality {}",
            details.hardware_properties.reality
        )),
    }
}

fn require_devicectl() -> Result<()> {
    const ERR_IS_DEVICECTL_INSTALLED: &str = "Could not query devicectl version: is it installed?";
    const ERR_PARSE: &str = "Could not parse devicectl version";

    let output = IosApp::xcrun()
        .args(["devicectl", "--version"])
        .output()
        .context(ERR_IS_DEVICECTL_INSTALLED)?;

    if !output.status.success() {
        bail!(ERR_IS_DEVICECTL_INSTALLED);
    }

    let output = String::from_utf8_lossy(&output.stdout);
    let Some((major, minor)) = output.trim().split_once('.') else {
        bail!(ERR_PARSE);
    };
    let (Ok(major), Ok(minor)) = (u32::from_str(major), u32::from_str(minor)) else {
        bail!(ERR_PARSE);
    };

    if (major, minor) < (651, 31) {
        bail!(
            "Your version of devicectl ({major}.{minor}) is too old; at least 651.31 is required"
        );
    }

    Ok(())
}

fn report_devicectl_error(title: &str, detail: &str, rsp: &[u8]) -> Result<()> {
    let mut stdout = StandardStream::stdout(ColorChoice::Auto);
    write_err(&mut stdout, title, detail)?;

    let json = serde_json::from_slice::<serde_json::Value>(rsp).with_context(|| {
        format!(
            "Failed to parse devicectl error: {}",
            String::from_utf8_lossy(rsp)
        )
    })?;
    let err = json
        .as_object()
        .and_then(|rsp| {
            rsp.get("error")?
                .as_object()?
                .get("userInfo")?
                .as_object()?
                .get("NSLocalizedDescription")?
                .as_object()?
                .get("string")?
                .as_str()
        })
        .with_context(|| {
            format!(
                "Failed to parse devicectl error: {}",
                String::from_utf8_lossy(rsp)
            )
        })?;

    Err(anyhow!("devicectl error: {}", err))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceCtlRsp<T> {
    pub result: T,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceCtlDeviceDetails {
    pub device_properties: DeviceCtlDeviceProperties,
    pub hardware_properties: DeviceCtlHardwareProperties,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceCtlDeviceProperties {
    pub boot_state: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceCtlHardwareProperties {
    pub reality: String,
}
