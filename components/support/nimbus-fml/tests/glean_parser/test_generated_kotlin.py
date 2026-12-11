# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at http://mozilla.org/MPL/2.0/.

"""Checks the generated `RecordedContext` against real `glean_parser` output."""

import os
import re
import shutil
import subprocess
from pathlib import Path

import pytest

CRATE = Path(__file__).resolve().parents[2]
FIXTURE = CRATE / "fixtures" / "fe" / "targeting" / "app.fml.yaml"
GLEAN_OBJECT = re.compile(r"NimbusSystem\.(\w+)\(")


def nimbus_fml(*args):
    binary = os.environ.get("NIMBUS_FML")
    cmd = [binary] if binary else ["cargo", "run", "--quiet", "-p", "nimbus-fml", "--"]
    subprocess.run([*cmd, *map(str, args)], check=True, cwd=CRATE)


def split_arguments(text):
    parts, depth, current = [], 0, ""
    for ch in text:
        if ch in "([{":
            depth += 1
        elif ch in ")]}":
            depth -= 1
        if ch == "," and depth == 0:
            parts.append(current)
            current = ""
        else:
            current += ch
    parts.append(current)
    return [p.strip() for p in parts if p.strip()]


def constructor_calls(kotlin):
    """Yields (class name, named arguments) for each Glean object built in `kotlin`."""
    for match in GLEAN_OBJECT.finditer(kotlin):
        depth, i = 1, match.end()
        while depth:
            depth += {"(": 1, ")": -1}.get(kotlin[i], 0)
            i += 1
        arguments = split_arguments(kotlin[match.end() : i - 1])
        yield match.group(1), [
            a.split("=")[0].strip() for a in arguments if re.match(r"\w+\s*=", a)
        ]


def glean_classes(glean_kotlin):
    classes = {}
    for match in re.finditer(r"data class (\w+)\((.*?)\)\s*:", glean_kotlin, re.S):
        classes[match.group(1)] = re.findall(r"var (\w+)\s*:", match.group(2))
    for match in re.finditer(r"(?:typealias|class) (\w+)", glean_kotlin):
        classes.setdefault(match.group(1), None)
    return classes


@pytest.fixture(scope="module")
def generated(tmp_path_factory):
    if shutil.which("glean_parser") is None:
        pytest.fail("glean_parser must be installed")
    work = tmp_path_factory.mktemp("targeting")
    manifest = work / "app.fml.yaml"
    shutil.copy(FIXTURE, manifest)

    nimbus_fml("generate-targeting-context", manifest)
    nimbus_fml("generate", "--language", "kotlin", "--channel", "release", manifest, work / "App.kt")
    subprocess.run(
        [
            "glean_parser", "translate", "--format", "kotlin", "--allow-reserved",
            "-s", "glean_namespace=org.example.app",
            "--output", work / "glean",
            work / "metrics" / "recorded_nimbus_context.yaml",
        ],
        check=True,
    )
    return (
        (work / "App.kt").read_text(),
        (work / "glean" / "NimbusSystem.kt").read_text(),
    )


def test_metric_is_accepted_and_exposes_the_metric_accessor(generated):
    kotlin, glean = generated
    assert "val recordedNimbusContext" in glean
    assert "NimbusSystem.recordedNimbusContext.set(" in kotlin


def test_every_glean_class_the_record_method_uses_exists(generated):
    kotlin, glean = generated
    classes = glean_classes(glean)
    used = {name for name, _ in constructor_calls(kotlin)} - {"recordedNimbusContext"}
    assert used
    assert used <= classes.keys(), used - classes.keys()


def test_record_passes_every_property_glean_declares(generated):
    kotlin, glean = generated
    classes = glean_classes(glean)
    for name, passed in constructor_calls(kotlin):
        declared = classes.get(name)
        if declared and passed:
            assert sorted(passed) == sorted(declared), name
