// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};
use termcolor::{ColorChoice, StandardStream};

use crate::cmd::{write_info, write_prompt};
use crate::protocol::StartAppProtocol;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IosApp {
    pub device_id: String,
    pub app_id: String,
}

impl IosApp {
    pub fn build_launch_cmd(&self, protocol: StartAppProtocol) -> Result<Command> {
        let mut args: Vec<Cow<str>> = ["simctl", "launch", &self.device_id, &self.app_id]
            .map(Cow::Borrowed)
            .into();

        let StartAppProtocol {
            reset_db,
            experiments,
            log_state,
            jexl_expression,
        } = protocol;

        if log_state || experiments.is_some() || reset_db || jexl_expression.is_some() {
            args.extend(["--", "--nimbus-cli", "--version", "1"].map(Into::into));

            if reset_db {
                args.push("--reset-db".into());
            }

            if log_state {
                args.push("--log-state".into());
            }

            if let Some(s) = experiments {
                args.push("--experiments".into());
                args.push(s.to_string().replace('\'', "&apos;").into());
            }

            if let Some(expr) = jexl_expression {
                let escaped = expr.replace('\'', "&apos;");
                args.push("--eval-jexl".into());
                args.push(escaped.into());
            }
        }

        let sh = format!(r#"xcrun {}"#, args.join(" \\\n        "));
        let mut stdout = StandardStream::stdout(ColorChoice::Auto);
        write_prompt(&mut stdout, &sh)?;

        let mut cmd = Self::xcrun();
        cmd.args(args.iter().map(AsRef::as_ref));
        Ok(cmd)
    }

    pub fn kill(&self) -> Result<bool> {
        let _ = Self::xcrun()
            .args(["simctl", "terminate", &self.device_id, &self.app_id])
            .output()?;
        Ok(true)
    }

    pub fn reset_app(&self) -> Result<bool> {
        Self::xcrun()
            .args([
                "simctl",
                "privacy",
                &self.device_id,
                "reset",
                "all",
                &self.app_id,
            ])
            .status()?;
        let data_dir = self.get_app_container("data")?;
        let groups = self.get_app_container("groups")?;

        let mut stdout = StandardStream::stdout(ColorChoice::Auto);
        write_info(&mut stdout, "Resetting the app")?;

        if !data_dir.is_empty() {
            write_prompt(&mut stdout, &format!("rm -Rf {}/* 2>/dev/null", data_dir))?;
            let _ = std::fs::remove_dir_all(&data_dir);
            let _ = std::fs::create_dir_all(&data_dir);
        }
        let lines = groups.split('\n');

        for line in lines {
            let words = line.splitn(2, '\t').collect::<Vec<_>>();
            if let [_, dir] = words.as_slice()
                && !dir.is_empty()
            {
                write_prompt(&mut stdout, &format!("rm -Rf {}/* 2>/dev/null", dir))?;
                let _ = std::fs::remove_dir_all(dir);
                let _ = std::fs::create_dir_all(dir);
            }
        }
        Ok(true)
    }

    pub fn tail_logs(&self, stream: &mut StandardStream) -> Result<bool> {
        write_prompt(
            stream,
            &format!("{} | xargs tail -f", self.get_log_file_command()),
        )?;
        let log_path = self.get_log_path()?;

        Ok(Command::new("tail")
            .arg("-f")
            .arg(&log_path)
            .spawn()?
            .wait()?
            .success())
    }

    pub fn capture_logs(&self, stream: &mut StandardStream, dest: &Path) -> Result<bool> {
        let log = self.get_log_path()?;
        write_prompt(
            stream,
            &format!(
                "{} | xargs -J %log_file% cp %log_file% {}",
                self.get_log_file_command(),
                dest.display(),
            ),
        )?;
        std::fs::copy(log, dest)?;
        Ok(true)
    }

    pub fn try_capture_jexl_result_logs(&self) -> Result<Vec<u8>> {
        Ok(Self::xcrun()
            .args([
                "simctl",
                "spawn",
                &self.device_id,
                "log",
                "show",
                "--predicate",
                "process == 'Client'",
                "--last",
                "10s",
                "--style",
                "compact",
            ])
            .output()?
            .stdout)
    }

    fn get_log_file_command(&self) -> String {
        format!(
            "find $(xcrun simctl get_app_container {0} {1} data) -name \\*.log",
            &self.device_id, &self.app_id
        )
    }

    fn get_app_container(&self, container: &str) -> Result<String> {
        // We need to get the app container directories, and delete them.
        let output = Self::xcrun()
            .args([
                "simctl",
                "get_app_container",
                &self.device_id,
                &self.app_id,
                container,
            ])
            .output()
            .context("Could not get an app-container from the simulator")?;

        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    fn get_log_path(&self) -> Result<PathBuf> {
        let data = self.get_app_container("data")?;
        let mut files = glob::glob(&format!("{}/**/*.log", data))?;

        files
            .next()
            .transpose()?
            .context("Logs are not available before the app is started for the first time")
    }

    fn xcrun() -> Command {
        let xcrun = std::env::var("XCRUN_PATH").unwrap_or_else(|_| "xcrun".to_string());
        Command::new(xcrun)
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::protocol::helpers::*;

    fn assert_ios_command(protocol: StartAppProtocol, expected_args: &[&str]) -> Result<()> {
        let app = IosApp {
            app_id: PACKAGE_NAME.into(),
            device_id: DEVICE_ID.into(),
        };

        let cmd = app.build_launch_cmd(protocol)?;
        assert_command_args(&cmd, "xcrun", expected_args.iter().copied())?;

        Ok(())
    }

    #[test]
    fn test_ios_commands() -> Result<()> {
        assert_ios_command(
            StartAppProtocol::default(),
            &["simctl", "launch", DEVICE_ID, PACKAGE_NAME],
        )?;

        assert_ios_command(
            StartAppProtocol {
                reset_db: true,
                ..Default::default()
            },
            &[
                "simctl",
                "launch",
                DEVICE_ID,
                PACKAGE_NAME,
                "--",
                "--nimbus-cli",
                "--version",
                "1",
                "--reset-db",
            ],
        )?;

        assert_ios_command(
            StartAppProtocol {
                log_state: true,
                ..Default::default()
            },
            &[
                "simctl",
                "launch",
                DEVICE_ID,
                PACKAGE_NAME,
                "--",
                "--nimbus-cli",
                "--version",
                "1",
                "--log-state",
            ],
        )?;

        assert_ios_command(
            StartAppProtocol {
                jexl_expression: Some("true"),
                ..Default::default()
            },
            &[
                "simctl",
                "launch",
                DEVICE_ID,
                PACKAGE_NAME,
                "--",
                "--nimbus-cli",
                "--version",
                "1",
                "--eval-jexl",
                "true",
            ],
        )?;

        assert_ios_command(
            StartAppProtocol {
                jexl_expression: Some("'true'"),
                ..Default::default()
            },
            &[
                "simctl",
                "launch",
                DEVICE_ID,
                PACKAGE_NAME,
                "--",
                "--nimbus-cli",
                "--version",
                "1",
                "--eval-jexl",
                "&apos;true&apos;",
            ],
        )?;

        assert_ios_command(
            StartAppProtocol {
                experiments: Some(&empty_experiments()),
                ..Default::default()
            },
            &[
                "simctl",
                "launch",
                DEVICE_ID,
                PACKAGE_NAME,
                "--",
                "--nimbus-cli",
                "--version",
                "1",
                "--experiments",
                r#"{"data":[]}"#,
            ],
        )?;

        assert_ios_command(
            StartAppProtocol {
                experiments: Some(&experiments()),
                ..Default::default()
            },
            &[
                "simctl",
                "launch",
                DEVICE_ID,
                PACKAGE_NAME,
                "--",
                "--nimbus-cli",
                "--version",
                "1",
                "--experiments",
                r#"{"data":[{"slug":"foo&apos;s experiment"}]}"#,
            ],
        )?;

        assert_ios_command(
            StartAppProtocol {
                reset_db: true,
                log_state: true,
                ..Default::default()
            },
            &[
                "simctl",
                "launch",
                DEVICE_ID,
                PACKAGE_NAME,
                "--",
                "--nimbus-cli",
                "--version",
                "1",
                "--reset-db",
                "--log-state",
            ],
        )?;

        assert_ios_command(
            StartAppProtocol {
                reset_db: true,
                log_state: true,
                experiments: Some(&empty_experiments()),
                ..Default::default()
            },
            &[
                "simctl",
                "launch",
                DEVICE_ID,
                PACKAGE_NAME,
                "--",
                "--nimbus-cli",
                "--version",
                "1",
                "--reset-db",
                "--log-state",
                "--experiments",
                r#"{"data":[]}"#,
            ],
        )?;

        Ok(())
    }
}
