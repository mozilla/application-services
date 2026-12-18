// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::{IsTerminal, Write};
use std::path::Path;

use glob::MatchOptions;
use termcolor::{Color, ColorChoice, ColorSpec, StandardStream, WriteColor};

use crate::backends;
use crate::backends::info::ManifestInfo;
use crate::command_line::commands::{
    GenerateExperimenterManifestCmd, GenerateSingleFileManifestCmd, GenerateStructCmd,
    GenerateTargetingContextCmd, LintCmd, PrintChannelsCmd, PrintInfoCmd, ValidateCmd,
};
use crate::error::FMLError::CliError;
use crate::error::{FMLError, Result};
use crate::frontend::ManifestFrontEnd;
use crate::intermediate_representation::{FeatureManifest, TargetLanguage};
use crate::lints::{self, Issue, LintReport};
use crate::parser::Parser;
use crate::targeting;
use crate::util::loaders::{FileLoader, FilePath, LoaderConfig};

/// Use this when recursively looking for files.
const MATCHING_FML_EXTENSION: &str = ".fml.yaml";

/// `ColorChoice::Auto` only looks at `TERM`, not at whether stdout is a terminal, so
/// on its own it writes escape codes into redirected output and CI logs.
fn stdout_stream() -> StandardStream {
    let choice = if std::io::stdout().is_terminal() {
        ColorChoice::Auto
    } else {
        ColorChoice::Never
    };
    StandardStream::stdout(choice)
}

pub(crate) fn generate_struct(cmd: &GenerateStructCmd) -> Result<()> {
    let files: FileLoader = TryFrom::try_from(&cmd.loader)?;

    let filename = &cmd.manifest;
    let input = files.file_path(filename)?;

    validate(&ValidateCmd {
        manifest: cmd.manifest.clone(),
        loader: cmd.loader.clone(),
    })?;

    match (&input, &cmd.output.is_dir()) {
        (FilePath::Remote(_), _) => generate_struct_single(&files, input, cmd),
        (FilePath::Local(file), _) if !file.exists() => Err(FMLError::CliError(format!(
            "Input file or directory `{}' does not exist",
            filename
        ))),
        (FilePath::Local(file), _) if file.is_file() => generate_struct_single(&files, input, cmd),
        (FilePath::Local(dir), true) if dir.is_dir() => generate_struct_from_dir(&files, cmd, dir),
        (_, true) => generate_struct_from_glob(&files, cmd, filename),
        _ => Err(FMLError::CliError(
            "Cannot generate a single output file from an input directory".to_string(),
        )),
    }
}

fn generate_struct_from_dir(files: &FileLoader, cmd: &GenerateStructCmd, cwd: &Path) -> Result<()> {
    let entries = cwd.read_dir()?;
    for entry in entries.filter_map(Result::ok) {
        let pb = entry.path();
        if pb.is_dir() {
            generate_struct_from_dir(files, cmd, &pb)?;
        } else if let Some(nm) = pb.file_name().map(|s| s.to_str().unwrap_or_default())
            && nm.ends_with(MATCHING_FML_EXTENSION)
        {
            let path = pb.as_path().into();
            generate_struct_single(files, path, cmd)?;
        }
    }
    Ok(())
}

fn generate_struct_from_glob(
    files: &FileLoader,
    cmd: &GenerateStructCmd,
    pattern: &str,
) -> Result<()> {
    use glob::glob_with;
    let entries = glob_with(pattern, MatchOptions::new()).unwrap();
    for entry in entries.filter_map(Result::ok) {
        let path = entry.as_path().into();
        generate_struct_single(files, path, cmd)?;
    }
    Ok(())
}

fn generate_struct_single(
    files: &FileLoader,
    manifest_path: FilePath,
    cmd: &GenerateStructCmd,
) -> Result<()> {
    let ir = load_feature_manifest(files.clone(), manifest_path, Some(&cmd.channel), false)?;
    generate_struct_from_ir(&ir, cmd)
}

fn generate_struct_from_ir(ir: &FeatureManifest, cmd: &GenerateStructCmd) -> Result<()> {
    let language = &cmd.language;
    ir.validate_manifest_for_lang(language)?;
    match language {
        TargetLanguage::Kotlin => backends::kotlin::generate_struct(ir, cmd)?,
        TargetLanguage::Swift => backends::swift::generate_struct(ir, cmd)?,
        _ => unimplemented!(
            "Unsupported output language for structs: {}",
            language.extension()
        ),
    };
    Ok(())
}

pub(crate) fn generate_experimenter_manifest(cmd: &GenerateExperimenterManifestCmd) -> Result<()> {
    let files: FileLoader = TryFrom::try_from(&cmd.loader)?;
    let path = files.file_path(&cmd.manifest)?;
    let ir = load_feature_manifest(files, path, None, cmd.loader.lax_gecko_pref_validation)?;
    backends::experimenter_manifest::generate_manifest(ir, cmd)?;
    Ok(())
}

pub(crate) fn generate_single_file_manifest(cmd: &GenerateSingleFileManifestCmd) -> Result<()> {
    let files: FileLoader = TryFrom::try_from(&cmd.loader)?;
    let path = files.file_path(&cmd.manifest)?;
    let fm = load_feature_manifest(
        files,
        path,
        Some(&cmd.channel),
        cmd.loader.lax_gecko_pref_validation,
    )?;
    let frontend: ManifestFrontEnd = fm.into();
    std::fs::write(&cmd.output, serde_yaml::to_string(&frontend)?)?;
    Ok(())
}

pub(crate) fn generate_targeting_context(cmd: &GenerateTargetingContextCmd) -> Result<()> {
    let files: FileLoader = TryFrom::try_from(&cmd.loader)?;
    let path = files.file_path(&cmd.manifest)?;
    let ir = load_feature_manifest(
        files.clone(),
        path.clone(),
        None,
        cmd.loader.lax_gecko_pref_validation,
    )?;

    let targeting = ir
        .targeting
        .as_ref()
        .ok_or_else(|| CliError(format!("`{}` has no `targeting` section", cmd.manifest)))?;
    let relative = targeting
        .metric()?
        .path
        .as_deref()
        .ok_or_else(|| CliError("the `targeting.metric` block has no `path`".to_string()))?;
    let FilePath::Local(output) = path.join(relative)? else {
        return Err(CliError(
            "the targeting metric can only be written next to a local manifest".to_string(),
        ));
    };

    let source = Path::new(&cmd.manifest)
        .file_name()
        .map_or_else(|| cmd.manifest.clone(), |n| n.to_string_lossy().to_string());
    let regenerate = format!("nimbus-fml generate-targeting-context {source}");
    let generated = targeting::metric::render(targeting, &source, &regenerate)?;

    let committed = std::fs::read_to_string(&output).ok();
    if cmd.check {
        return match committed {
            Some(c) if targeting::metric::same_definition(&c, &generated) => Ok(()),
            _ => Err(CliError(format!(
                "{} is out of date with the `targeting` section of {source}. Regenerate it with: {regenerate}",
                output.display()
            ))),
        };
    }

    if committed.as_deref() != Some(generated.as_str()) {
        if let Some(dir) = output.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&output, generated)?;
    }
    Ok(())
}

fn load_feature_manifest(
    files: FileLoader,
    path: FilePath,
    channel: Option<&str>,
    lax_gecko_pref_validation: bool,
) -> Result<FeatureManifest> {
    let parser: Parser = Parser::new(files, path)?;
    let ir = parser.get_intermediate_representation(channel)?;
    ir.validate_manifest_with(lax_gecko_pref_validation)?;
    Ok(ir)
}

pub(crate) fn fetch_file(files: &LoaderConfig, nm: &str) -> Result<()> {
    let files: FileLoader = files.try_into()?;
    let file = files.file_path(nm)?;

    let string = files.read_to_string(&file)?;

    println!("{}", string);
    Ok(())
}

fn output_ok(stream: &mut impl WriteColor, title: &str) -> Result<()> {
    write!(stream, "✅ ")?;
    stream.set_color(ColorSpec::new().set_fg(Some(Color::Green)))?;
    writeln!(stream, "{title}")?;
    stream.reset()?;

    Ok(())
}

fn output_note(stream: &mut impl WriteColor, title: &str) -> Result<()> {
    write!(stream, "ℹ️ ")?;
    stream.set_color(ColorSpec::new().set_fg(Some(Color::Yellow)))?;
    writeln!(stream, "{title}")?;
    stream.reset()?;

    Ok(())
}

/// The width lint help text wraps to.
const HELP_WIDTH: usize = 88;

/// The column the message starts in.
const LINT_NAME_WIDTH: usize = 26;

fn wrapped(text: &str, initial_indent: &str, subsequent_indent: &str) -> String {
    let options = textwrap::Options::new(HELP_WIDTH)
        .initial_indent(initial_indent)
        .subsequent_indent(subsequent_indent)
        // Lint prose is full of kebab-case names; don't break them at the hyphens.
        .word_splitter(textwrap::WordSplitter::NoHyphenation);
    textwrap::fill(text, options)
}

fn output_issue(stream: &mut impl WriteColor, report: &Issue) -> Result<()> {
    write!(stream, "  ⚠️  ")?;
    stream.set_color(ColorSpec::new().set_fg(Some(Color::Yellow)))?;
    write!(stream, "{:<LINT_NAME_WIDTH$}", report.lint)?;
    stream.reset()?;
    writeln!(stream, "{}", report.message)?;

    Ok(())
}

/// Print the issues grouped by location, followed by the guidance for each lint
/// that fired.
///
/// Guidance is only shown once per issue, not once per lint.
fn output_issues(stream: &mut impl WriteColor, report: &LintReport) -> Result<()> {
    let mut group: Option<(&Option<String>, &String)> = None;

    for issue in &report.issues {
        let this = (&issue.module, &issue.subject);
        if group != Some(this) {
            if group.is_some() {
                writeln!(stream)?;
            }
            group = Some(this);

            stream.set_color(ColorSpec::new().set_bold(true))?;
            write!(stream, "{}", issue.subject)?;
            stream.reset()?;
            match &issue.module {
                Some(module) => writeln!(stream, " (imported from {module})")?,
                None => writeln!(stream)?,
            }
        }
        output_issue(stream, issue)?;
    }

    let lints = report.triggered_lints();
    if !lints.is_empty() {
        writeln!(stream, "\nWhat to do about these:")?;
        for lint in lints {
            stream.set_color(ColorSpec::new().set_bold(true))?;
            writeln!(stream, "  {}", lint.name)?;
            stream.reset()?;
            writeln!(stream, "{}", wrapped(lint.help, "    ", "    "))?;
        }
        writeln!(stream)?;
    }

    Ok(())
}

fn output_err(stream: &mut impl WriteColor, title: &str, detail: &str) -> Result<()> {
    writeln!(stream, "❎ ")?;
    stream.set_color(ColorSpec::new().set_fg(Some(Color::Red)))?;
    writeln!(stream, "{title}")?;
    stream.reset()?;
    writeln!(stream, ": {detail}")?;

    Ok(())
}

pub(crate) fn validate(cmd: &ValidateCmd) -> Result<()> {
    let mut stdout = stdout_stream();

    let files: FileLoader = TryFrom::try_from(&cmd.loader)?;

    let filename = &cmd.manifest;
    let file_path = files.file_path(filename)?;
    let parser: Parser = Parser::new(files, file_path.clone())?;
    let mut loading = HashSet::new();
    let manifest_front_end = parser.load_manifest(&file_path, &mut loading)?;

    let iter_includes = loading.iter().map(|id| id.to_string());

    let channels = manifest_front_end.channels();
    if channels.is_empty() {
        output_note(
            &mut stdout,
            &format!(
                "Loaded modules:\n- {}\n",
                iter_includes.collect::<Vec<String>>().join("\n- ")
            ),
        )?;
        output_ok(
            &mut stdout,
            &format!(
                "{}\n{}\n{}",
                "The manifest is valid for including in other files. To be imported, or used as an app manifest, it requires the following:",
                "- A `channels` list",
                "- An `about` block",
            ),
        )?;
        return Ok(());
    }
    let intermediate_representation =
        parser
            .get_intermediate_representation(None)
            .inspect_err(|e| {
                output_err(&mut stdout, "Manifest is invalid", &e.to_string()).unwrap();
            })?;

    output_note(
        &mut stdout,
        &format!(
            "Loaded modules:\n- {}\n",
            iter_includes
                .chain(
                    intermediate_representation
                        .all_imports
                        .keys()
                        .map(|m| m.to_string())
                )
                .collect::<Vec<String>>()
                .join("\n- ")
        ),
    )?;

    writeln!(&mut stdout, "Validating manifest for different channels:")?;

    let results = channels
        .iter()
        .map(|c| {
            let intermediate_representation = parser.get_intermediate_representation(Some(c));
            match intermediate_representation {
                Ok(ir) => (
                    c,
                    ir.validate_manifest_with(cmd.loader.lax_gecko_pref_validation),
                ),
                Err(e) => (c, Err(e)),
            }
        })
        .collect::<Vec<(&String, Result<_>)>>();

    let mut error_count = 0;
    for (channel, result) in results {
        match result {
            Ok(_) => {
                output_ok(&mut stdout, &format!("{channel:.<20}valid"))?;
            }
            Err(e) => {
                error_count += 1;
                output_err(
                    &mut stdout,
                    &format!("{channel:.<20}invalid"),
                    &e.to_string(),
                )?;
            }
        };
    }

    if error_count > 0 {
        return Err(CliError(format!(
            "Manifest contains error(s) in {} channel{}",
            error_count,
            if error_count > 1 { "s" } else { "" }
        )));
    }

    Ok(())
}

fn lint_report(cmd: &LintCmd) -> Result<LintReport> {
    let files: FileLoader = TryFrom::try_from(&cmd.loader)?;
    let file_path = files.file_path(&cmd.manifest)?;

    let parser: Parser = Parser::new(files, file_path.clone())?;

    // Linting an invalid manifest would report nonsense.
    let ir = parser
        .get_intermediate_representation(None)
        .and_then(|ir| {
            ir.validate_manifest_with(cmd.loader.lax_gecko_pref_validation)
                .map(|_| ir)
        })
        .map_err(|e| {
            CliError(format!(
                "{e}\nA manifest has to be valid before it can be linted; run `nimbus-fml validate` for details"
            ))
        })?;

    Ok(lints::lint_manifest(&ir))
}

pub(crate) fn lint(cmd: &LintCmd) -> Result<()> {
    let mut stdout = stdout_stream();

    let report = lint_report(cmd)?;

    output_issues(&mut stdout, &report)?;
    output_lint_summary(&mut stdout, &report)?;

    if let Some(code_review_json_path) = &cmd.code_review_json {
        write_code_review_json(&cmd.manifest, &report, code_review_json_path)?;
    }

    writeln!(stdout)?;

    let error_count = report.issue_count();
    if error_count > 0 {
        return Err(CliError("Manifest has lint error(s)".into()));
    }

    Ok(())
}

fn write_code_review_json(manifest_path: &str, report: &LintReport, path: &Path) -> Result<()> {
    let payload = generate_code_review_json(manifest_path, report);

    let mut f = OpenOptions::new()
        .write(true)
        .truncate(true)
        .create(true)
        .open(path)?;
    serde_json::to_writer(&mut f, &payload)?;
    writeln!(f)?;

    Ok(())
}

fn generate_code_review_json(manifest_path: &str, report: &LintReport) -> serde_json::Value {
    let error_count = report.issue_count();

    if error_count > 0 {
        serde_json::json!({
            manifest_path: [
                {
                    "path": manifest_path,
                    "line": null,
                    "column": null,
                    "level": "error",
                    "message": format!("There are {error_count} error(s) in this Feature Manifest. Check the task for the full list or run:\n\n./mach android nimbus-cli fml lint {manifest_path}"),
                }
            ],
        })
    } else {
        serde_json::json!({})
    }
}

fn output_suppressed(stream: &mut impl WriteColor, report: &LintReport) -> Result<()> {
    if report.suppressed == 0 {
        return Ok(());
    }
    output_note(
        stream,
        &format!("{} issue(s) silenced by `no-lint`", report.suppressed),
    )
}

fn output_lint_summary(stream: &mut impl WriteColor, report: &LintReport) -> Result<()> {
    if report.is_empty() {
        output_ok(stream, "No issues.")?;
        return output_suppressed(stream, report);
    }

    let error_count = report.issue_count();
    let subject_count = report.subject_count();
    writeln!(
        stream,
        "Found {error_count} error(s) in {subject_count} location(s).\n",
    )?;
    output_suppressed(stream, report)?;
    writeln!(
        stream,
        "{}",
        wrapped(
            "A lint that doesn't apply can be switched off for a single feature with a `no-lint: [LINT_NAME]` annotation on that feature.",
            "",
            "",
        )
    )?;

    Ok(())
}

pub(crate) fn list_lints() -> Result<()> {
    output_lint_list(&mut stdout_stream())
}

fn output_lint_list(stream: &mut impl WriteColor) -> Result<()> {
    const CATEGORY_WIDTH: usize = 15;

    writeln!(
        stream,
        "{:<LINT_NAME_WIDTH$}{:<CATEGORY_WIDTH$}DESCRIPTION",
        "LINT", "CATEGORY"
    )?;
    for lint in lints::ALL_LINTS.iter() {
        writeln!(
            stream,
            "{:<LINT_NAME_WIDTH$}{:<CATEGORY_WIDTH$}{}",
            lint.name,
            lint.category.as_str(),
            lint.description
        )?;
    }

    Ok(())
}

pub(crate) fn print_channels(cmd: &PrintChannelsCmd) -> Result<()> {
    let files = TryFrom::try_from(&cmd.loader)?;
    let manifest = Parser::load_frontend(files, &cmd.manifest)?;
    let channels = manifest.channels();
    if cmd.as_json {
        let json = serde_json::Value::from(channels);
        println!("{}", json);
    } else {
        println!("{}", channels.join("\n"));
    }
    Ok(())
}

pub(crate) fn print_info(cmd: &PrintInfoCmd) -> Result<()> {
    let files: FileLoader = TryFrom::try_from(&cmd.loader)?;
    let path = files.file_path(&cmd.manifest)?;
    let fm = load_feature_manifest(files, path.clone(), cmd.channel.as_deref(), false)?;
    let info = if let Some(feature_id) = &cmd.feature {
        ManifestInfo::from_feature(&path, &fm, feature_id)?
    } else {
        ManifestInfo::from(&path, &fm)
    };
    if cmd.as_json {
        println!("{}", info.to_json()?);
    } else {
        println!("{}", info.to_yaml()?);
    }
    Ok(())
}

#[cfg(test)]
mod test {
    use tempfile::NamedTempFile;

    use super::*;
    use crate::util::{join, pkg_dir};

    pub(crate) const MANIFEST_PATHS: &[&str] = &[
        "fixtures/ir/simple_nimbus_validation.fml.yaml",
        "fixtures/ir/simple_nimbus_validation.fml.yaml",
        "fixtures/ir/with_objects.fml.yaml",
        "fixtures/ir/full_homescreen.fml.yaml",
        "fixtures/fe/importing/simple/app.yaml",
        "fixtures/fe/importing/diamond/00-app.yaml",
        "fixtures/fe/gecko-pref.yaml",
    ];

    #[test]
    fn test_importing_simple_experimenter_manifest() -> Result<()> {
        // Both the app and lib files declare features, so we should have an experimenter manifest file with two features.
        let tmpfile = NamedTempFile::new()?;
        let cmd = create_experimenter_manifest_cmd(
            "fixtures/fe/importing/simple/app.yaml",
            tmpfile.path(),
        )?;
        generate_experimenter_manifest(&cmd)?;

        let manifest: serde_yaml::Value = serde_yaml::from_reader(&tmpfile)?;
        println!("{:?}", manifest);

        assert!(manifest.is_mapping());
        let manifest = manifest.as_mapping().unwrap();

        assert!(manifest.contains_key("homescreen"));
        assert!(manifest.contains_key("search"));

        Ok(())
    }

    #[test]
    fn test_generate_experimenter_gecko_prefs() -> Result<()> {
        let tmpfile = NamedTempFile::new()?;
        let cmd = create_experimenter_manifest_cmd("fixtures/fe/gecko-pref.yaml", tmpfile.path())?;
        generate_experimenter_manifest(&cmd)?;

        let manifest: serde_yaml::Value = serde_yaml::from_reader(&tmpfile)?;
        println!("{:?}", manifest);

        let variables = manifest
            .get("gecko-nimbus-validation")
            .unwrap()
            .get("variables")
            .unwrap();

        fn assert_pref_var(
            variable: &serde_yaml::Value,
            expected_pref: &str,
            expected_branch: &str,
        ) {
            let pref_annotation = variable.get("setPref").unwrap();
            let pref = pref_annotation.get("pref").unwrap().as_str().unwrap();
            assert_eq!(pref, expected_pref);
            let branch = pref_annotation.get("branch").unwrap().as_str().unwrap();
            assert_eq!(branch, expected_branch);
        }

        assert_pref_var(
            variables.get("test-preference-bool").unwrap(),
            "gecko.nimbus.test.bool",
            "default",
        );

        assert_pref_var(
            variables.get("test-preference-int").unwrap(),
            "gecko.nimbus.test.int",
            "default",
        );

        assert_pref_var(
            variables.get("test-preference-string").unwrap(),
            "gecko.nimbus.test.string",
            "default",
        );

        Ok(())
    }

    #[test]
    fn test_generate_catches_invalid_feature() -> Result<(), FMLError> {
        let manifest = join(
            pkg_dir(),
            "fixtures/fe/invalid/invalid_default_value_for_one_channel.fml.yaml",
        );
        let output = NamedTempFile::new()?;

        let cmd: GenerateStructCmd = GenerateStructCmd {
            manifest,
            output: output.path().into(),
            language: TargetLanguage::ExperimenterYAML,
            channel: "app-debug".to_string(),
            loader: Default::default(),
        };

        let result = generate_struct(&cmd);
        assert!(result.is_err());
        Ok(())
    }

    #[test]
    fn test_validate_command() -> Result<()> {
        let paths = MANIFEST_PATHS
            .iter()
            .filter(|p| p.ends_with(".yaml"))
            .chain([&"fixtures/fe/no_about_no_channels.yaml"])
            .collect::<Vec<&&str>>();
        for path in paths {
            let manifest = join(pkg_dir(), path);
            let cmd = ValidateCmd {
                loader: Default::default(),
                manifest,
            };
            validate(&cmd)?;
        }
        Ok(())
    }

    fn lint_cmd(path: &str) -> LintCmd {
        LintCmd {
            manifest: join(pkg_dir(), path),
            ..Default::default()
        }
    }

    /// The lints a fixture trips, sorted and deduplicated.
    fn lints_for(path: &str) -> Result<Vec<&'static str>> {
        let report = lint_report(&lint_cmd(path))?;
        let mut lints: Vec<_> = report.issues.iter().map(|f| f.lint).collect();
        lints.sort_unstable();
        lints.dedup();
        Ok(lints)
    }

    #[test]
    fn test_lint_command_says_nothing_about_a_well_formed_manifest() -> Result<()> {
        let path = "fixtures/fe/lints/well-formed.fml.yaml";
        assert_eq!(lints_for(path)?, Vec::<&str>::new());

        // Warnings are all the lints produce by default, so this succeeds.
        lint(&lint_cmd(path))?;
        Ok(())
    }

    #[test]
    fn test_lint_command_finds_the_problems_in_a_manifest() -> Result<()> {
        assert_eq!(
            lints_for("fixtures/fe/lints/needs-work.fml.yaml")?,
            vec![
                "COMMON_PREFIX",
                "DEEP_NESTING",
                "MISSING_CONTACTS",
                "NEGATED_BOOLEAN",
                "TERSE_DESCRIPTION",
                "TODO_IN_DESCRIPTION",
                "TRIVIAL_ENUM",
                "TYPE_IN_NAME",
                "TYPE_NAME_CASING",
                "UNUSED_TYPE",
            ]
        );
        Ok(())
    }

    #[test]
    fn test_lint_command_reports_unknown_names_at_both_levels() -> Result<()> {
        let report = lint_report(&lint_cmd("fixtures/fe/lints/suppressions.fml.yaml"))?;
        let unknown: Vec<_> = report
            .issues
            .iter()
            .filter(|f| f.lint == "UNKNOWN_LINT")
            .map(|f| (f.subject.as_str(), f.message.as_str()))
            .collect();

        assert_eq!(
            unknown,
            vec![(
                "feature `legacy-feature`",
                "`no-lint` names `NOT_A_REAL_LINT`, which isn't a lint"
            ),]
        );
        Ok(())
    }

    /// Render a report the way `lint` does, minus the colour.
    fn rendered(report: &LintReport) -> Result<String> {
        let mut buffer = termcolor::Buffer::no_color();
        output_issues(&mut buffer, report)?;
        output_lint_summary(&mut buffer, report)?;
        Ok(String::from_utf8(buffer.into_inner()).expect("output is UTF-8"))
    }

    #[test]
    fn test_every_issue_says_what_it_is_about() -> Result<()> {
        // Issues are grouped by feature, so two of the same lint in one feature
        // are only distinguishable by their messages.
        let cmd = lint_cmd("fixtures/fe/lints/needs-work.fml.yaml");
        let report = lint_report(&cmd)?;
        let output = rendered(&report)?;

        let issues: Vec<_> = output
            .lines()
            .filter(|l| l.trim_start().starts_with(['⚠', '❎']))
            .collect();
        assert_eq!(issues.len(), report.issues.len());

        let distinct: HashSet<_> = issues.iter().collect();
        assert_eq!(
            distinct.len(),
            issues.len(),
            "two issues render identically:\n{output}"
        );

        Ok(())
    }

    #[test]
    fn test_help_is_printed_once_per_lint() -> Result<()> {
        let cmd = lint_cmd("fixtures/fe/lints/needs-work.fml.yaml");
        let report = lint_report(&cmd)?;
        // The help is wrapped, so match against it unwrapped.
        let output = rendered(&report)?
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");

        // The fixture trips TERSE_DESCRIPTION twice.
        assert_eq!(
            output
                .matches("use the description to say what changes when the value changes")
                .count(),
            1
        );

        Ok(())
    }

    #[test]
    fn test_grouping_names_each_subject_once() -> Result<()> {
        let cmd = lint_cmd("fixtures/fe/lints/needs-work.fml.yaml");
        let report = lint_report(&cmd)?;
        let output = rendered(&report)?;

        for subject in ["feature `myBadFeature`", "object `unusedObject`"] {
            assert_eq!(
                output.matches(&format!("\n{subject}\n")).count()
                    + usize::from(output.starts_with(&format!("{subject}\n"))),
                1,
                "{subject} should head exactly one group:\n{output}"
            );
        }

        Ok(())
    }

    #[test]
    fn test_summary_counts_what_was_found() -> Result<()> {
        let cmd = lint_cmd("fixtures/fe/lints/needs-work.fml.yaml");
        let report = lint_report(&cmd)?;

        let expected = "Found 12 error(s) in 3 location(s).";

        println!("{}", rendered(&report)?);
        assert!(rendered(&report)?.contains(expected), "{expected}");

        let clean = lint_report(&lint_cmd("fixtures/fe/lints/well-formed.fml.yaml"))?;
        assert!(rendered(&clean)?.contains("No issues"));

        Ok(())
    }

    #[test]
    fn test_lint_command_code_review_json() -> Result<()> {
        const PATH: &str = "fixtures/fe/lints/needs-work.fml.yaml";

        let cmd = lint_cmd(PATH);
        let report = lint_report(&cmd)?;

        let json = generate_code_review_json(PATH, &report);

        assert!(json.is_object());
        assert!(json[PATH].is_array());

        let entries = json[PATH].as_array().unwrap();

        assert_eq!(entries.len(), 1);

        let entry = &entries[0];

        assert_eq!(entry["path"], PATH);
        assert_eq!(entry["line"], serde_json::Value::Null);
        assert_eq!(entry["column"], serde_json::Value::Null);
        assert_eq!(entry["level"], "error");
        assert_eq!(
            entry["message"],
            format!(
                "There are 12 error(s) in this Feature Manifest. Check the task for the full list or run:\n\n./mach android nimbus-cli fml lint {PATH}"
            )
        );

        Ok(())
    }

    #[test]
    fn test_lint_command_includes_imported_features_by_default() -> Result<()> {
        let path = "fixtures/fe/importing/simple/app.yaml";

        let cmd = lint_cmd(path);
        let report = lint_report(&cmd)?;
        assert!(report.issues.iter().any(|f| f.module.is_some()));

        Ok(())
    }

    #[test]
    fn test_lint_list_names_every_lint() -> Result<()> {
        let mut buffer = termcolor::Buffer::no_color();
        output_lint_list(&mut buffer)?;
        let output = String::from_utf8(buffer.into_inner()).expect("output is UTF-8");

        // A header, then one row per lint and nothing else.
        assert_eq!(output.lines().count(), lints::ALL_LINTS.len() + 1);

        for lint in lints::ALL_LINTS.iter() {
            let row = output
                .lines()
                .find(|l| l.starts_with(lint.name))
                .unwrap_or_else(|| panic!("{} should be listed:\n{output}", lint.name));
            assert!(row.contains(lint.category.as_str()), "{row}");
            assert!(row.contains(lint.description), "{row}");
        }

        Ok(())
    }

    /// A lint no fixture trips is either raising nothing at all, or is only ever
    /// tested through the module that declares it.
    #[test]
    fn test_every_lint_is_tripped_by_a_fixture() -> Result<()> {
        let mut fired: HashSet<&str> = HashSet::new();

        for entry in std::fs::read_dir(join(pkg_dir(), "fixtures/fe/lints"))? {
            let name = entry?.file_name().to_string_lossy().to_string();
            // `invalid.fml.yaml` is there to be rejected before any lint runs.
            if !name.ends_with(MATCHING_FML_EXTENSION) || name == "invalid.fml.yaml" {
                continue;
            }

            let cmd = lint_cmd(&format!("fixtures/fe/lints/{name}"));
            fired.extend(lint_report(&cmd)?.issues.iter().map(|f| f.lint));
        }

        let missing: Vec<_> = lints::ALL_LINTS
            .iter()
            .map(|l| l.name)
            .filter(|name| !fired.contains(name))
            .collect();
        assert_eq!(
            missing,
            Vec::<&str>::new(),
            "no fixture in fixtures/fe/lints trips these"
        );

        Ok(())
    }

    #[test]
    fn test_lint_command_needs_a_valid_manifest() {
        let cmd = lint_cmd("fixtures/fe/lints/invalid.fml.yaml");

        let error = lint(&cmd).expect_err("An invalid manifest should be an error");
        assert!(
            error.to_string().contains("run `nimbus-fml validate`"),
            "{error}"
        );
    }

    #[test]
    fn test_lint_included_type_libraries() -> Result<()> {
        let cmd = lint_cmd("fixtures/lints/include-type-library/app-used.fml.yaml");
        let report = lint_report(&cmd)?;

        assert!(report.is_empty(), "unexpected issues: {:?}", report.issues);

        let cmd = lint_cmd("fixtures/lints/include-type-library/app-unused.fml.yaml");
        let report = lint_report(&cmd)?;
        assert_eq!(
            &report.issues[..],
            &[
                Issue {
                    lint: "UNUSED_TYPE",
                    module: None,
                    subject: "enum `MetaSyntacticVariable`".into(),
                    member: None,
                    message: "No feature in this manifest uses this enum".into()
                },
                Issue {
                    lint: "UNUSED_TYPE",
                    module: None,
                    subject: "object `AVeryComplicatedObject`".into(),
                    member: None,
                    message: "No feature in this manifest uses this object".into()
                }
            ]
        );

        Ok(())
    }

    #[test]
    fn test_validate_command_fails_on_bad_default_value_for_one_channel() -> Result<()> {
        let path = "fixtures/fe/invalid/invalid_default_value_for_one_channel.fml.yaml";
        let manifest = join(pkg_dir(), path);
        let cmd = ValidateCmd {
            loader: Default::default(),
            manifest,
        };
        let result = validate(&cmd);

        assert!(result.is_err());

        match result.err().unwrap() {
            CliError(error) => {
                assert_eq!(error, "Manifest contains error(s) in 1 channel");
            }
            _ => panic!("Error is not a ValidationError"),
        };

        Ok(())
    }

    pub(crate) fn create_experimenter_manifest_cmd(
        path: &str,
        output: &Path,
    ) -> Result<GenerateExperimenterManifestCmd> {
        let manifest = join(pkg_dir(), path);
        let loader = Default::default();
        Ok(GenerateExperimenterManifestCmd {
            manifest,
            output: output.into(),
            loader,
        })
    }

    fn test_single_merged_manifest_file(path: &str, channel: &str) -> Result<()> {
        let manifest = join(pkg_dir(), path);
        let loader = Default::default();

        // Load the source file, and get the default_json()
        let files: FileLoader = TryFrom::try_from(&loader)?;
        let src = files.file_path(&manifest)?;
        let fm = load_feature_manifest(files, src, Some(channel), false)?;
        let expected = fm.default_json();

        let output = NamedTempFile::new()?;

        // Generate the merged file
        let cmd = GenerateSingleFileManifestCmd {
            loader: Default::default(),
            manifest,
            output: output.path().into(),
            channel: channel.to_string(),
        };
        generate_single_file_manifest(&cmd)?;

        // Reload the generated file, and get the default_json()
        let dest = FilePath::Local(output.path().into());
        let files: FileLoader = TryFrom::try_from(&loader)?;
        let fm = load_feature_manifest(files, dest, Some(channel), false)?;
        let observed = fm.default_json();

        // They should be the same.
        assert_eq!(expected, observed);

        Ok(())
    }

    #[test]
    fn test_single_file_command() -> Result<()> {
        test_single_merged_manifest_file("fixtures/fe/browser.yaml", "release")?;
        test_single_merged_manifest_file(
            "fixtures/fe/importing/including-imports/ui.fml.yaml",
            "none",
        )?;
        test_single_merged_manifest_file(
            "fixtures/fe/importing/including-imports/app.fml.yaml",
            "release",
        )?;
        test_single_merged_manifest_file("fixtures/fe/importing/overrides/app.fml.yaml", "debug")?;
        test_single_merged_manifest_file("fixtures/fe/importing/overrides/lib.fml.yaml", "debug")?;
        test_single_merged_manifest_file("fixtures/fe/importing/diamond/00-app.yaml", "debug")?;
        test_single_merged_manifest_file("fixtures/fe/importing/diamond/01-lib.yaml", "debug")?;
        test_single_merged_manifest_file("fixtures/fe/importing/diamond/02-sublib.yaml", "debug")?;
        test_single_merged_manifest_file("fixtures/fe/misc-features.yaml", "debug")?;
        Ok(())
    }
}

#[cfg(all(
    test,
    feature = "jsonschema-tests",
    not(feature = "all-features-workaround")
))]
mod test_jsonschema {
    use std::fs;

    use jsonschema::JSONSchema;
    use tempfile::NamedTempFile;

    use super::test::{MANIFEST_PATHS, create_experimenter_manifest_cmd};
    use super::*;
    use crate::backends::experimenter_manifest::ExperimenterManifest;
    use crate::util::{join, pkg_dir};

    fn validate_against_experimenter_schema<P: AsRef<Path>>(
        schema_path: P,
        generated_yaml: &serde_yaml::Value,
    ) -> Result<()> {
        let generated_manifest: ExperimenterManifest =
            serde_yaml::from_value(generated_yaml.to_owned())?;
        let generated_json = serde_json::to_value(generated_manifest)?;

        let schema = fs::read_to_string(&schema_path)?;
        let schema: serde_json::Value = serde_json::from_str(&schema)?;
        let compiled = JSONSchema::compile(&schema).expect("The schema is invalid");
        let res = compiled.validate(&generated_json);
        if let Err(e) = res {
            panic!(
                "Validation errors: \n{}",
                e.map(|e| e.to_string()).collect::<Vec<String>>().join("\n")
            );
        }
        Ok(())
    }

    #[test]
    fn test_schema_validation() -> Result<()> {
        for path in MANIFEST_PATHS {
            let output = NamedTempFile::new()?;
            let cmd = create_experimenter_manifest_cmd(path, output.path())?;
            generate_experimenter_manifest(&cmd)?;

            let generated = fs::read_to_string(&cmd.output)?;
            let generated_yaml = serde_yaml::from_str(&generated)?;
            validate_against_experimenter_schema(
                join(pkg_dir(), "ExperimentFeatureManifest.schema.json"),
                &generated_yaml,
            )?;
        }
        Ok(())
    }
}

#[cfg(all(
    test,
    any(feature = "kotlin-tests", feature = "swift-tests"),
    not(feature = "all-features-workaround")
))]
mod test_common {
    //! Utilities shared by the kotlin and swift test modules.

    use std::path::PathBuf;

    use anyhow::{Context, anyhow};
    use tempfile::NamedTempFile;

    use super::*;
    use crate::frontend::AboutBlock;
    use crate::util::{join, pkg_dir};

    pub(crate) fn generate_and_assert(
        test_script: &str,
        manifest: &str,
        channel: &str,
    ) -> Result<()> {
        let output = NamedTempFile::new()?;
        let cmd = create_command_from_test(test_script, manifest, channel, output.path())?;
        generate_struct(&cmd)?;
        run_script_with_generated_code(
            &cmd.language,
            &[cmd.output.as_path().display().to_string()],
            test_script,
        )?;
        Ok(())
    }

    fn generate_struct_cli_overrides(from_cli: AboutBlock, cmd: &GenerateStructCmd) -> Result<()> {
        let files: FileLoader = TryFrom::try_from(&cmd.loader)?;
        let path = files.file_path(&cmd.manifest)?;
        let mut ir = load_feature_manifest(files, path, Some(&cmd.channel), false)?;

        // We do a dance here to make sure that we can override class names and package names during tests,
        // and while we still have to support setting those options from the command line.
        // We will deprecate setting classnames, package names etc, then we can simplify.
        let from_file = ir.about;
        let kotlin_about = from_cli.kotlin_about.or(from_file.kotlin_about);
        let swift_about = from_cli.swift_about.or(from_file.swift_about);
        let about = AboutBlock {
            kotlin_about,
            swift_about,
            ..Default::default()
        };
        ir.about = about;

        generate_struct_from_ir(&ir, cmd)
    }

    // Given a manifest.fml and script.kts in the tests directory generate
    // a manifest.kt and run the script against it.
    pub(crate) fn generate_and_assert_with_config(
        test_script: &str,
        manifest: &str,
        channel: &str,
        config_about: AboutBlock,
    ) -> Result<()> {
        let output = NamedTempFile::new()?;
        let cmd = create_command_from_test(test_script, manifest, channel, output.path())?;
        generate_struct_cli_overrides(config_about, &cmd)?;
        run_script_with_generated_code(
            &cmd.language,
            &[cmd.output.as_path().display().to_string()],
            test_script,
        )?;
        Ok(())
    }

    pub(crate) fn create_command_from_test(
        test_script: &str,
        manifest: &str,
        channel: &str,
        output: &Path,
    ) -> Result<GenerateStructCmd, crate::error::FMLError> {
        let test_script = join(pkg_dir(), test_script);
        let pbuf = PathBuf::from(&test_script);
        let ext = pbuf
            .extension()
            .with_context(|| format!("Require a test_script with an extension: {test_script}"))?;
        let language: TargetLanguage = ext.try_into()?;
        let manifest_fml = join(pkg_dir(), manifest);
        let loader = Default::default();
        Ok(GenerateStructCmd {
            manifest: manifest_fml,
            output: output.into(),
            language,
            channel: channel.into(),
            loader,
        })
    }

    pub(crate) fn generate_multiple_and_assert(
        test_script: &str,
        manifests: &[(&str, &str)],
    ) -> Result<()> {
        let cmds = manifests
            .iter()
            .map(|(manifest, channel)| {
                let output = NamedTempFile::new()?;
                let cmd = create_command_from_test(test_script, manifest, channel, output.path())?;
                generate_struct(&cmd)?;
                Ok(cmd)
            })
            .collect::<Result<Vec<_>>>()?;

        let first = cmds
            .first()
            .expect("At least one manifests are always used");
        let language = &first.language;

        let manifests_out = cmds
            .iter()
            .map(|cmd| cmd.output.display().to_string())
            .collect::<Vec<_>>();

        run_script_with_generated_code(language, &manifests_out, test_script)?;
        Ok(())
    }

    fn run_script_with_generated_code(
        language: &TargetLanguage,
        #[allow(unused_variables)] manifests_out: &[String],
        #[allow(unused_variables)] test_script: &str,
    ) -> Result<()> {
        match language {
            #[cfg(all(feature = "kotlin-tests", not(feature = "all-features-workaround")))]
            TargetLanguage::Kotlin => {
                backends::kotlin::test::run_script_with_generated_code(manifests_out, test_script)?
            }

            #[cfg(all(feature = "swift-tests", not(feature = "all-features-workaround")))]
            TargetLanguage::Swift => backends::swift::test::run_script_with_generated_code(
                manifests_out,
                test_script.as_ref(),
            )?,

            _ => unimplemented!(),
        }

        #[allow(unreachable_code)]
        Ok(())
    }
}

#[cfg(all(
    test,
    feature = "kotlin-tests",
    not(feature = "all-features-workaround")
))]
mod kts_tests {
    use crate::frontend::{AboutBlock, KotlinAboutBlock};

    use super::test_common::{
        generate_and_assert, generate_and_assert_with_config, generate_multiple_and_assert,
    };
    use super::*;

    #[test]
    fn test_simple_validation_code_from_ir() -> Result<()> {
        generate_and_assert(
            "test/simple_nimbus_validation.kts",
            "fixtures/ir/simple_nimbus_validation.fml.yaml",
            "release",
        )?;
        Ok(())
    }

    #[test]
    fn test_with_objects_code_from_ir() -> Result<()> {
        generate_and_assert(
            "test/with_objects.kts",
            "fixtures/ir/with_objects.fml.yaml",
            "release",
        )?;
        Ok(())
    }

    #[test]
    fn test_with_full_homescreen_from_ir() -> Result<()> {
        generate_and_assert(
            "test/full_homescreen.kts",
            "fixtures/ir/full_homescreen.fml.yaml",
            "release",
        )?;
        Ok(())
    }

    #[test]
    fn test_with_full_fenix_release() -> Result<()> {
        generate_and_assert_with_config(
            "test/fenix_release.kts",
            "fixtures/fe/browser.yaml",
            "release",
            AboutBlock {
                kotlin_about: Some(KotlinAboutBlock {
                    package: "com.example.app".to_string(),
                    class: "com.example.release.FxNimbus".to_string(),
                }),
                swift_about: None,
                ..Default::default()
            },
        )?;
        Ok(())
    }

    #[test]
    fn test_with_full_fenix_nightly() -> Result<()> {
        generate_and_assert_with_config(
            "test/fenix_nightly.kts",
            "fixtures/fe/browser.yaml",
            "nightly",
            AboutBlock {
                kotlin_about: Some(KotlinAboutBlock {
                    package: "com.example.app".to_string(),
                    class: "com.example.nightly.FxNimbus".to_string(),
                }),
                swift_about: None,
                ..Default::default()
            },
        )?;
        Ok(())
    }

    #[test]
    fn test_with_full_fenix_nightly_with_prefs() -> Result<()> {
        generate_and_assert_with_config(
            "test/fenix_nightly.kts",
            "fixtures/fe/browser-with-prefs.yaml",
            "nightly",
            AboutBlock {
                kotlin_about: Some(KotlinAboutBlock {
                    package: "com.example.app".to_string(),
                    class: "com.example.nightly.FxNimbus".to_string(),
                }),
                swift_about: None,
                ..Default::default()
            },
        )?;
        Ok(())
    }

    #[test]
    fn test_with_dx_improvements() -> Result<()> {
        generate_and_assert(
            "test/dx_improvements_testing.kts",
            "fixtures/fe/dx_improvements.yaml",
            "testing",
        )?;
        Ok(())
    }

    #[test]
    fn test_with_app_menu_from_ir() -> Result<()> {
        generate_and_assert(
            "test/app_menu.kts",
            "fixtures/ir/app_menu.fml.yaml",
            "release",
        )?;
        Ok(())
    }

    #[test]
    fn test_with_bundled_resources_kts() -> Result<()> {
        generate_and_assert(
            "test/bundled_resources.kts",
            "fixtures/fe/bundled_resouces.yaml",
            "testing",
        )?;
        Ok(())
    }

    #[test]
    fn test_importing_simple_kts() -> Result<()> {
        generate_multiple_and_assert(
            "test/importing/simple/app_debug.kts",
            &[
                ("fixtures/fe/importing/simple/lib.yaml", "debug"),
                ("fixtures/fe/importing/simple/app.yaml", "debug"),
            ],
        )?;
        Ok(())
    }

    #[test]
    fn test_importing_channel_mismatching_kts() -> Result<()> {
        generate_multiple_and_assert(
            "test/importing/channels/app_debug.kts",
            &[
                ("fixtures/fe/importing/channels/app.fml.yaml", "app-debug"),
                ("fixtures/fe/importing/channels/lib.fml.yaml", "debug"),
            ],
        )?;
        Ok(())
    }

    #[test]
    fn test_importing_override_defaults_kts() -> Result<()> {
        generate_multiple_and_assert(
            "test/importing/overrides/app_debug.kts",
            &[
                ("fixtures/fe/importing/overrides/app.fml.yaml", "debug"),
                ("fixtures/fe/importing/overrides/lib.fml.yaml", "debug"),
            ],
        )?;
        Ok(())
    }

    #[test]
    fn test_importing_override_defaults_coverall_kts() -> Result<()> {
        generate_multiple_and_assert(
            "test/importing/overrides-coverall/app_debug.kts",
            &[
                (
                    "fixtures/fe/importing/overrides-coverall/app.fml.yaml",
                    "debug",
                ),
                (
                    "fixtures/fe/importing/overrides-coverall/lib.fml.yaml",
                    "debug",
                ),
            ],
        )?;
        Ok(())
    }

    #[test]
    fn test_importing_diamond_overrides_kts() -> Result<()> {
        // In this test, sublib implements a feature.
        // Both lib and app offer some configuration, and both app and lib
        // need to import sublib.
        generate_multiple_and_assert(
            "test/importing/diamond/00-app.kts",
            &[
                ("fixtures/fe/importing/diamond/00-app.yaml", "debug"),
                ("fixtures/fe/importing/diamond/01-lib.yaml", "debug"),
                ("fixtures/fe/importing/diamond/02-sublib.yaml", "debug"),
            ],
        )?;
        Ok(())
    }

    #[test]
    #[ignore]
    fn test_importing_reexporting_features() -> Result<()> {
        // In this test, sublib implements a feature.
        // Both lib and app offer some configuration, but app doesn't need to know
        // that the feature is provided by sublib– where the feature lives
        // is an implementation detail, and should be encapsulated by lib.
        // This is currently not possible, but filed as EXP-2540.
        generate_multiple_and_assert(
            "test/importing/reexporting/00-app.kts",
            &[
                ("fixtures/fe/importing/reexporting/00-app.yaml", "debug"),
                ("fixtures/fe/importing/reexporting/01-lib.yaml", "debug"),
                ("fixtures/fe/importing/reexporting/02-sublib.yaml", "debug"),
            ],
        )?;
        Ok(())
    }

    #[test]
    fn test_importing_including_imports_kts() -> Result<()> {
        generate_multiple_and_assert(
            "test/importing/including-imports/app_release.kts",
            &[
                (
                    "fixtures/fe/importing/including-imports/ui.fml.yaml",
                    "none",
                ),
                (
                    "fixtures/fe/importing/including-imports/app.fml.yaml",
                    "release",
                ),
            ],
        )?;
        Ok(())
    }

    #[test]
    fn regression_test_concurrent_access_of_feature_holder_kts() -> Result<()> {
        generate_and_assert(
            "test/threadsafe_feature_holder.kts",
            "fixtures/fe/browser.yaml",
            "release",
        )?;
        Ok(())
    }

    #[test]
    fn test_with_coenrolled_features_and_imports_kts() -> Result<()> {
        generate_multiple_and_assert(
            "test/allow_coenrolling.kts",
            &[
                ("fixtures/fe/importing/coenrolling/app.fml.yaml", "release"),
                ("fixtures/fe/importing/coenrolling/ui.fml.yaml", "release"),
            ],
        )?;
        Ok(())
    }

    #[test]
    fn test_with_preference_overrides_kt() -> Result<()> {
        generate_multiple_and_assert(
            "test/pref_overrides.kts",
            &[("fixtures/fe/pref_overrides.fml.yaml", "debug")],
        )?;
        Ok(())
    }
}

#[cfg(all(
    test,
    feature = "swift-tests",
    not(feature = "all-features-workaround")
))]
mod swift_tests {
    use super::test_common::{generate_and_assert, generate_multiple_and_assert};
    use super::*;

    #[test]
    fn test_with_app_menu_swift_from_ir() -> Result<()> {
        generate_and_assert(
            "test/app_menu.swift",
            "fixtures/ir/app_menu.fml.yaml",
            "release",
        )?;
        Ok(())
    }

    #[test]
    fn test_with_objects_swift_from_ir() -> Result<()> {
        generate_and_assert(
            "test/with_objects.swift",
            "fixtures/ir/with_objects.fml.yaml",
            "release",
        )?;
        Ok(())
    }

    #[test]
    fn test_with_bundled_resources_swift() -> Result<()> {
        generate_and_assert(
            "test/bundled_resources.swift",
            "fixtures/fe/bundled_resouces.yaml",
            "testing",
        )?;
        Ok(())
    }

    #[test]
    fn test_with_full_fenix_release_swift() -> Result<()> {
        generate_and_assert(
            "test/fenix_release.swift",
            "fixtures/fe/browser.yaml",
            "release",
        )?;
        Ok(())
    }

    #[test]
    fn test_with_full_fenix_nightly_swift() -> Result<()> {
        generate_and_assert(
            "test/fenix_nightly.swift",
            "fixtures/fe/browser.yaml",
            "nightly",
        )?;
        Ok(())
    }

    #[test]
    fn test_with_full_firefox_swift() -> Result<()> {
        generate_and_assert(
            "test/firefox_ios_release.swift",
            "fixtures/fe/including/ios.yaml",
            "release",
        )?;
        Ok(())
    }

    #[test]
    fn test_importing_simple_swift() -> Result<()> {
        generate_multiple_and_assert(
            "test/importing/simple/app_debug.swift",
            &[
                ("fixtures/fe/importing/simple/app.yaml", "debug"),
                ("fixtures/fe/importing/simple/lib.yaml", "debug"),
            ],
        )?;
        Ok(())
    }

    #[test]
    fn test_importing_override_defaults_swift() -> Result<()> {
        generate_multiple_and_assert(
            "test/importing/overrides/app_debug.swift",
            &[
                ("fixtures/fe/importing/overrides/app.fml.yaml", "debug"),
                ("fixtures/fe/importing/overrides/lib.fml.yaml", "debug"),
            ],
        )?;
        Ok(())
    }
    #[test]
    fn test_importing_diamond_overrides_swift() -> Result<()> {
        // In this test, sublib implements a feature.
        // Both lib and app offer some configuration, and both app and lib
        // need to import sublib.
        generate_multiple_and_assert(
            "test/importing/diamond/00-app.swift",
            &[
                ("fixtures/fe/importing/diamond/00-app.yaml", "debug"),
                ("fixtures/fe/importing/diamond/01-lib.yaml", "debug"),
                ("fixtures/fe/importing/diamond/02-sublib.yaml", "debug"),
            ],
        )?;
        Ok(())
    }

    #[test]
    fn test_importing_including_imports_swift() -> Result<()> {
        generate_multiple_and_assert(
            "test/importing/including-imports/app_release.swift",
            &[
                (
                    "fixtures/fe/importing/including-imports/ui.fml.yaml",
                    "none",
                ),
                (
                    "fixtures/fe/importing/including-imports/app.fml.yaml",
                    "release",
                ),
            ],
        )?;
        Ok(())
    }
    #[test]
    fn regression_test_concurrent_access_of_feature_holder_swift() -> Result<()> {
        generate_and_assert(
            "test/threadsafe_feature_holder.swift",
            "fixtures/fe/browser.yaml",
            "release",
        )?;
        Ok(())
    }

    #[test]
    fn test_with_coenrolled_features_and_imports_swift() -> Result<()> {
        generate_multiple_and_assert(
            "test/allow_coenrolling.swift",
            &[
                ("fixtures/fe/importing/coenrolling/app.fml.yaml", "release"),
                ("fixtures/fe/importing/coenrolling/ui.fml.yaml", "release"),
            ],
        )?;
        Ok(())
    }

    #[test]
    fn test_with_preference_overrides_swift() -> Result<()> {
        generate_multiple_and_assert(
            "test/pref_overrides.swift",
            &[("fixtures/fe/pref_overrides.fml.yaml", "debug")],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod targeting_test {
    use std::path::PathBuf;

    use tempfile::{TempDir, tempdir};

    use super::*;
    use crate::command_line::commands::GenerateStructCmd;
    use crate::targeting::AttributeSource;
    use crate::util::{join, pkg_dir};

    const FIXTURE: &str = "fixtures/fe/targeting/app.fml.yaml";
    const METRIC_FILE: &str = "metrics/recorded_nimbus_context.yaml";

    struct App {
        dir: TempDir,
    }

    impl App {
        fn new() -> Self {
            Self::with_manifest(&std::fs::read_to_string(join(pkg_dir(), FIXTURE)).unwrap())
        }

        fn with_manifest(yaml: &str) -> Self {
            let dir = tempdir().unwrap();
            std::fs::write(dir.path().join("app.fml.yaml"), yaml).unwrap();
            Self { dir }
        }

        fn manifest(&self) -> String {
            self.dir.path().join("app.fml.yaml").display().to_string()
        }

        fn metric_file(&self) -> PathBuf {
            self.dir.path().join(METRIC_FILE)
        }

        fn targeting_cmd(&self, check: bool) -> GenerateTargetingContextCmd {
            GenerateTargetingContextCmd {
                manifest: self.manifest(),
                check,
                loader: Default::default(),
            }
        }

        fn generate(&self) -> Result<()> {
            generate_targeting_context(&self.targeting_cmd(false))
        }

        fn check(&self) -> Result<()> {
            generate_targeting_context(&self.targeting_cmd(true))
        }

        fn edit_manifest(&self, from: &str, to: &str) {
            let path = self.dir.path().join("app.fml.yaml");
            let yaml = std::fs::read_to_string(&path).unwrap();
            assert!(yaml.contains(from));
            std::fs::write(path, yaml.replace(from, to)).unwrap();
        }
    }

    #[test]
    fn test_generates_the_metric_file_next_to_the_manifest() -> Result<()> {
        let app = App::new();
        app.generate()?;

        let text = std::fs::read_to_string(app.metric_file())?;
        assert!(text.starts_with("# AUTOGENERATED from app.fml.yaml. DO NOT EDIT."));
        assert!(text.contains("nimbus-fml generate-targeting-context app.fml.yaml"));

        let yaml: serde_yaml::Value = serde_yaml::from_str(&text)?;
        let metric = &yaml["nimbus_system"]["recorded_nimbus_context"];
        assert_eq!(metric["type"], "object");
        assert_eq!(metric["lifetime"], "application");
        assert_eq!(metric["send_in_pings"][0], "nimbus-targeting-context");

        let props = &metric["structure"]["properties"];
        assert_eq!(props["is_first_run"]["type"], "boolean");
        assert_eq!(props["appearance"]["type"], "string");
        assert!(props.get("isFirstRun").is_none());
        assert!(props["os_version"].is_null(), "built-ins are not recorded");
        Ok(())
    }

    #[test]
    fn test_regenerating_unchanged_manifest_does_not_rewrite_the_file() -> Result<()> {
        let app = App::new();
        app.generate()?;
        let before = std::fs::metadata(app.metric_file())?.modified()?;
        std::thread::sleep(std::time::Duration::from_millis(20));
        app.generate()?;
        assert_eq!(before, std::fs::metadata(app.metric_file())?.modified()?);
        Ok(())
    }

    #[test]
    fn test_check_fails_until_the_file_is_generated() -> Result<()> {
        let app = App::new();
        assert!(app.check().is_err());
        app.generate()?;
        app.check()
    }

    #[test]
    fn test_check_names_the_command_to_run_when_out_of_date() -> Result<()> {
        let app = App::new();
        app.generate()?;
        app.edit_manifest(
            "    locale:\n      type: String",
            "    new_attribute:\n      type: Boolean\n      description: New.\n    locale:\n      type: String",
        );
        let err = app.check().unwrap_err().to_string();
        assert!(err.contains("out of date"), "{err}");
        assert!(
            err.contains("nimbus-fml generate-targeting-context app.fml.yaml"),
            "{err}"
        );

        app.generate()?;
        app.check()
    }

    #[test]
    fn test_check_ignores_comments_and_formatting() -> Result<()> {
        let app = App::new();
        app.generate()?;
        let text = std::fs::read_to_string(app.metric_file())?;
        std::fs::write(
            app.metric_file(),
            text.replace("DO NOT EDIT.", "DO NOT EDIT (from an older generator).")
                .replace("\n\n", "\n"),
        )?;
        app.check()
    }

    #[test]
    fn test_manifest_without_targeting_is_an_error() {
        let app = App::with_manifest("channels: [release]\nfeatures: {}\n");
        let err = app.generate().unwrap_err().to_string();
        assert!(err.contains("no `targeting` section"), "{err}");
    }

    #[test]
    fn test_metric_block_needs_a_path() {
        let app = App::new();
        app.edit_manifest("    path: metrics/recorded_nimbus_context.yaml\n", "");
        let err = app.generate().unwrap_err().to_string();
        assert!(err.contains("no `path`"), "{err}");
    }

    #[test]
    fn test_invalid_targeting_fails_validation() {
        let app = App::new();
        app.edit_manifest("type: Option<Int>", "type: Map<String, Int>");
        assert!(app.generate().is_err());
    }

    fn single_file(app: &App) -> Result<ManifestFrontEnd> {
        let output = app.dir.path().join("single.yaml");
        generate_single_file_manifest(&GenerateSingleFileManifestCmd {
            manifest: app.manifest(),
            output: output.clone(),
            channel: "release".into(),
            loader: Default::default(),
        })?;
        let files: FileLoader = TryFrom::try_from(&LoaderConfig::default())?;
        Parser::load_frontend(files, &output.display().to_string())
    }

    #[test]
    fn test_single_file_round_trips_the_targeting_section() -> Result<()> {
        let app = App::new();
        let frontend = single_file(&app)?;
        let block = frontend.targeting.expect("the section survives");

        assert_eq!(block.attributes["is_first_run"].variable_type, "Boolean");
        assert_eq!(
            block.attributes["is_first_run"].source,
            AttributeSource::App
        );
        assert!(block.attributes["isFirstRun"].deprecated);
        assert_eq!(
            block.event_queries["days_opened_in_last_28"],
            "'app_opened'|eventCountNonZero('Days', 28, 0)"
        );

        let metric = block.metric.expect("the metric survives");
        assert_eq!(metric.name, "recorded_nimbus_context");
        assert_eq!(metric.path, None);
        Ok(())
    }

    #[test]
    fn test_single_file_adds_sdk_builtins_without_overriding_the_app() -> Result<()> {
        let app = App::new();
        let block = single_file(&app)?.targeting.unwrap();

        assert_eq!(block.attributes["os_version"].source, AttributeSource::Sdk);
        assert_eq!(block.attributes["nimbus_id"].source, AttributeSource::Sdk);
        assert_eq!(block.attributes["locale"].source, AttributeSource::App);
        assert_eq!(block.attributes["locale"].variable_type, "String");
        Ok(())
    }

    #[test]
    fn test_single_file_output_is_loadable_and_regenerates_the_same_metric() -> Result<()> {
        let app = App::new();
        let _ = single_file(&app)?;

        let from_source = {
            app.generate()?;
            std::fs::read_to_string(app.metric_file())?
        };

        let dir = tempdir()?;
        std::fs::copy(
            app.dir.path().join("single.yaml"),
            dir.path().join("single.fml.yaml"),
        )?;
        std::fs::write(
            dir.path().join("single.fml.yaml"),
            std::fs::read_to_string(dir.path().join("single.fml.yaml"))?.replacen(
                "category: nimbus_system",
                "path: out.yaml\n    category: nimbus_system",
                1,
            ),
        )?;
        generate_targeting_context(&GenerateTargetingContextCmd {
            manifest: dir.path().join("single.fml.yaml").display().to_string(),
            check: false,
            loader: Default::default(),
        })?;
        let from_single_file = std::fs::read_to_string(dir.path().join("out.yaml"))?;

        assert!(crate::targeting::metric::same_definition(
            &from_source,
            &from_single_file
        ));
        Ok(())
    }

    #[test]
    fn test_kotlin_generation_includes_the_recorded_context_class() -> Result<()> {
        let app = App::new();
        let output = app.dir.path().join("AppNimbus.kt");
        generate_struct(&GenerateStructCmd {
            manifest: app.manifest(),
            output: output.clone(),
            language: TargetLanguage::Kotlin,
            channel: "release".into(),
            loader: Default::default(),
        })?;
        let kt = std::fs::read_to_string(output)?;

        assert!(kt.contains("import org.mozilla.experiments.nimbus.internal.RecordedContext"));
        assert!(kt.contains("import org.example.app.GleanMetrics.NimbusSystem"));
        assert!(kt.contains("class RecordedNimbusContext("));
        assert!(kt.contains("val isFirstRun: Boolean,"));
        assert!(kt.contains("val appearance: Appearance,"));
        assert!(kt.contains("\"is_first_run\" to isFirstRun,"));
        assert!(!kt.contains("osVersion"));
        assert!(!kt.contains("isFirstRun: String"));
        Ok(())
    }

    #[test]
    fn test_manifest_without_targeting_generates_no_recorded_context() -> Result<()> {
        let output = tempdir()?;
        let out = output.path().join("Out.kt");
        generate_struct(&GenerateStructCmd {
            manifest: join(pkg_dir(), "fixtures/fe/browser.yaml"),
            output: out.clone(),
            language: TargetLanguage::Kotlin,
            channel: "release".into(),
            loader: Default::default(),
        })?;
        assert!(!std::fs::read_to_string(out)?.contains("RecordedContext"));
        Ok(())
    }

    #[test]
    fn test_targeting_in_an_imported_manifest_is_rejected() {
        let app = App::with_manifest(
            "about:\n  description: app\n  kotlin: { package: a.b, class: .C }\nchannels: [release]\nimports:\n  - path: lib.fml.yaml\n    channel: release\n    features: {}\nfeatures: {}\n",
        );
        std::fs::write(
            app.dir.path().join("lib.fml.yaml"),
            "about:\n  description: lib\n  kotlin: { package: a.b, class: .D }\nchannels: [release]\nfeatures: {}\ntargeting:\n  attributes:\n    a: { type: Boolean, description: d }\n",
        )
        .unwrap();
        let err = app.generate().unwrap_err().to_string();
        assert!(err.contains("root manifest"), "{err}");
    }

    #[test]
    fn test_targeting_declared_in_parent_and_included_file_is_rejected() {
        let section = "targeting:\n  attributes:\n    a: { type: Boolean, description: d }\n";
        let app = App::with_manifest(&format!(
            "channels: [release]\nincludes: [part.fml.yaml]\nfeatures: {{}}\n{section}"
        ));
        std::fs::write(
            app.dir.path().join("part.fml.yaml"),
            format!("channels: [release]\nfeatures: {{}}\n{section}"),
        )
        .unwrap();
        let err = app.generate().unwrap_err().to_string();
        assert!(err.contains("declared in both"), "{err}");
    }

    #[test]
    fn test_targeting_in_an_included_file_is_used() -> Result<()> {
        let app =
            App::with_manifest("channels: [release]\nincludes: [part.fml.yaml]\nfeatures: {}\n");
        std::fs::write(
            app.dir.path().join("part.fml.yaml"),
            "channels: [release]\nfeatures: {}\ntargeting:\n  metric: { path: m.yaml, category: c, name: n }\n  attributes:\n    a: { type: Boolean, description: d }\n",
        )
        .unwrap();
        app.generate()?;
        assert!(std::fs::read_to_string(app.dir.path().join("m.yaml"))?.contains("a:"));
        Ok(())
    }
}
