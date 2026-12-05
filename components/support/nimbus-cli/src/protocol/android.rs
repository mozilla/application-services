// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::borrow::Cow;
use std::path::Path;
use std::process::Command;

use anyhow::{Result, bail};
use termcolor::{ColorChoice, StandardStream};

use crate::cmd::write_prompt;
use crate::protocol::StartAppProtocol;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AndroidApp {
    pub device_id: Option<String>,
    pub package_name: String,
}

impl AndroidApp {
    pub fn build_launch_cmd(&self, protocol: StartAppProtocol) -> Result<Command> {
        let mut args = Vec::<Cow<str>>::new();

        let StartAppProtocol {
            reset_db,
            experiments,
            log_state,
            jexl_expression,
        } = protocol;

        if log_state || experiments.is_some() || reset_db || jexl_expression.is_some() {
            args.extend(["am", "broadcast"].map(Into::into));
            args.extend([
                "-p".into(),
                Cow::Borrowed(&*self.package_name),
                "-a".into(),
                "org.mozilla.fenix.NIMBUS_TOOLING".into(),
                "-f".into(),
                // android.content.Intent.FLAG_INCLUDE_STOPPED_PACKAGES
                "0x20".into(),
            ]);
            args.extend(["--esn", "nimbus-cli", "--ei", "version", "1"].map(Into::into));

            if reset_db {
                args.extend(["--ez", "reset-db", "true"].map(Into::into));
            }

            if let Some(s) = experiments {
                let json = s.to_string().replace('\'', "&apos;");
                args.extend(["--es".into(), "experiments".into(), json.into()]);
            }

            if log_state {
                args.extend(["--ez", "log-state", "true"].map(Into::into));
            }

            if let Some(expr) = jexl_expression {
                let escaped = expr.replace('\'', "&apos;");
                args.extend(["--es", "eval-jexl"].map(Into::into));
                args.push(escaped.into());
            };
        } else {
            args.extend(["am", "start"].map(Into::into));
            args.push("-n".into());
            args.push(format!("{}/.App", self.package_name).into());
            args.extend(
                [
                    "-a",
                    "android.intent.action.MAIN",
                    "-c",
                    "android.intent.category.LAUNCHER",
                ]
                .map(Into::into),
            );
        }

        let mut stdout = StandardStream::stdout(ColorChoice::Auto);
        write_prompt(
            &mut stdout,
            &format!("adb shell -- {}", args.join(" \\\n        ")),
        )?;

        let mut cmd = self.adb();
        cmd.args(["shell", "--"])
            .args(args.iter().map(AsRef::as_ref));

        Ok(cmd)
    }

    pub fn kill(&self) -> Result<bool> {
        Ok(self
            .adb()
            .args(["shell", "--", "am", "force-stop", &self.package_name])
            .spawn()?
            .wait()?
            .success())
    }

    pub fn reset_app(&self) -> Result<bool> {
        Ok(self
            .adb()
            .args(["shell", "--", "pm", "clear", &self.package_name])
            .spawn()?
            .wait()?
            .success())
    }

    pub fn tail_logs(&self, stream: &mut StandardStream) -> Result<bool> {
        let mut args = self.get_logcat_args();
        args.append(&mut vec!["-v", "color"]);
        write_prompt(stream, &format!("adb {}", args.join(" ")))?;
        Ok(self.adb().args(args).spawn()?.wait()?.success())
    }

    pub fn capture_logs(&self, stream: &mut StandardStream, dest: &Path) -> Result<bool> {
        let mut args = self.get_logcat_args();
        args.append(&mut vec!["-d"]);
        write_prompt(
            stream,
            &format!("adb {} > {}", args.join(" "), dest.display()),
        )?;
        let output = self.adb().args(args).output()?;
        std::fs::write(dest, String::from_utf8_lossy(&output.stdout).to_string())?;
        Ok(true)
    }

    pub fn try_capture_jexl_result_logs(&self) -> Result<Vec<u8>> {
        Ok(self
            .adb()
            .args([
                "logcat",
                // Dump logs to stdout and exit.
                "-d",
                // Silence the default log filter.
                "-s",
                // Dump only logs tagged NimbusTooling at INFO or higher.
                "NimbusTooling:I",
            ])
            .output()?
            .stdout)
    }

    pub fn clear_logs(&self) -> Result<()> {
        let output = self.adb().args(["logcat", "-c"]).output()?;

        if !output.status.success() {
            bail!("{}", String::from_utf8_lossy(&output.stderr));
        }

        Ok(())
    }

    fn get_logcat_args(&self) -> Vec<&'static str> {
        vec!["logcat", "-b", "main"]
    }

    fn adb(&self) -> Command {
        #[cfg(target_os = "windows")]
        const ADB: &str = "adb.exe";

        #[cfg(not(target_os = "windows"))]
        const ADB: &str = "adb";

        let adb = std::env::var("ADB_PATH").unwrap_or_else(|_| ADB.into());

        let mut cmd = Command::new(adb);
        if let Some(id) = &self.device_id {
            cmd.args(["-s", id]);
        }

        cmd
    }
}
