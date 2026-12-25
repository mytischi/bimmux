"""Verify every `python extras/...` and `bimmux ...` command in skill/SKILL.md code blocks."""

from __future__ import annotations

import ast
import re
import shlex
import subprocess
import sys
from pathlib import Path

from conftest import _candidate_pythons

SHELL_LANGS = {"", "powershell", "ps1", "pwsh", "bash", "sh", "shell", "cmd"}
OPT_TOKEN_RE = re.compile(r"^(--[a-zA-Z0-9][a-zA-Z0-9-]*|-[a-zA-Z])$")
HELP_OPT_RE = re.compile(r"(?:^|[\s,\[])(--[a-zA-Z0-9][a-zA-Z0-9-]*|-[a-zA-Z])(?=[=\s,\[\]]|$)")


def _strip_shell_comment(line: str) -> str:
    in_single = False
    in_double = False
    for i, ch in enumerate(line):
        if ch == "'" and not in_double:
            in_single = not in_single
        elif ch == '"' and not in_single:
            in_double = not in_double
        elif ch == "#" and not in_single and not in_double:
            if i == 0 or line[i - 1].isspace():
                return line[:i]
    return line


def _split_pipeline(line: str) -> list[str]:
    parts: list[str] = []
    buf: list[str] = []
    in_single = False
    in_double = False
    for ch in line:
        if ch == "'" and not in_double:
            in_single = not in_single
        elif ch == '"' and not in_single:
            in_double = not in_double
        if ch == "|" and not in_single and not in_double:
            parts.append("".join(buf).strip())
            buf = []
        else:
            buf.append(ch)
    if buf:
        parts.append("".join(buf).strip())
    return [p for p in parts if p]


def extract_code_block_commands(md_text: str) -> list[tuple[int, str]]:
    """Extract shell pipeline stage commands from fenced code blocks in markdown."""
    commands: list[tuple[int, str]] = []
    in_fence = False
    fence_lang = ""
    buf_lines: list[tuple[int, str]] = []

    for lineno, raw_line in enumerate(md_text.splitlines(), 1):
        stripped = raw_line.strip()
        if not in_fence:
            if stripped.startswith("```"):
                in_fence = True
                fence_lang = stripped[3:].strip().lower()
                buf_lines = []
            continue
        if stripped.startswith("```"):
            if fence_lang in SHELL_LANGS:
                # Join PowerShell backtick (`) and POSIX (\) line continuations
                merged: list[tuple[int, str]] = []
                cur_line_no = 0
                cur_text = ""
                for ln, text in buf_lines:
                    cleaned = _strip_shell_comment(text).rstrip()
                    if not cleaned.strip():
                        if cur_text:
                            merged.append((cur_line_no, cur_text))
                            cur_text = ""
                        continue
                    if not cur_text:
                        cur_line_no = ln
                    if cleaned.endswith("`") or cleaned.endswith("\\"):
                        cur_text += cleaned[:-1] + " "
                    else:
                        cur_text += cleaned
                        merged.append((cur_line_no, cur_text))
                        cur_text = ""
                if cur_text:
                    merged.append((cur_line_no, cur_text))

                for ln, full_cmd in merged:
                    for stage in _split_pipeline(full_cmd):
                        commands.append((ln, stage))
            in_fence = False
            fence_lang = ""
            buf_lines = []
        else:
            buf_lines.append((lineno, raw_line))

    return commands


def _parse_argparse_options_from_help(script_path: Path) -> set[str] | None:
    """Run `<python> <script> --help` (trying venv pythons if optional deps are missing)."""
    for py in _candidate_pythons():
        proc = subprocess.run(
            [py, str(script_path), "--help"],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=20,
        )
        if proc.returncode == 0:
            opts: set[str] = set()
            for line in proc.stdout.splitlines():
                for m in HELP_OPT_RE.finditer(line):
                    opts.add(m.group(1))
            if opts:
                return opts
    return None


def _parse_argparse_options_from_ast(script_path: Path) -> set[str]:
    """Fallback when optional third-party deps prevent running `--help`: inspect add_argument() calls."""
    tree = ast.parse(script_path.read_text(encoding="utf-8"), filename=str(script_path))
    opts: set[str] = {"-h", "--help"}
    for node in ast.walk(tree):
        if isinstance(node, ast.Call) and isinstance(node.func, ast.Attribute) and node.func.attr == "add_argument":
            for arg in node.args:
                if isinstance(arg, ast.Constant) and isinstance(arg.value, str) and arg.value.startswith("-"):
                    opts.add(arg.value)
    return opts


def _options_for_python_extra(script_path: Path) -> set[str]:
    help_opts = _parse_argparse_options_from_help(script_path)
    if help_opts is not None:
        return help_opts
    return _parse_argparse_options_from_ast(script_path)


def test_skill_md_python_extras_commands_match_argparse(repo_root: Path) -> None:
    skill_md = repo_root / "skill" / "SKILL.md"
    commands = extract_code_block_commands(skill_md.read_text(encoding="utf-8"))

    checked = 0
    errors: list[str] = []

    for lineno, cmd in commands:
        try:
            tokens = shlex.split(cmd, posix=True)
        except ValueError:
            tokens = cmd.split()
        if not tokens:
            continue

        script_path: Path | None = None
        arg_tokens: list[str] = []

        if tokens[0] in ("python", "python3") and len(tokens) >= 2 and tokens[1].startswith("extras/"):
            script_path = repo_root / tokens[1]
            arg_tokens = tokens[2:]
        elif tokens[0] == "bimmux" and len(tokens) >= 2 and tokens[1] == "agr":
            script_path = repo_root / "extras" / "agr" / "bimmux_agr.py"
            arg_tokens = tokens[2:]
        else:
            continue

        checked += 1
        if not script_path.is_file():
            errors.append(f"SKILL.md:{lineno}: missing script {script_path}: {cmd}")
            continue

        valid_opts = _options_for_python_extra(script_path)
        for tok in arg_tokens:
            if tok == "-":
                continue
            opt_name = tok.split("=", 1)[0]
            if OPT_TOKEN_RE.match(opt_name) and opt_name not in valid_opts:
                errors.append(
                    f"SKILL.md:{lineno}: unknown option {opt_name!r} for {script_path.relative_to(repo_root)} "
                    f"(valid: {sorted(valid_opts)}) in: {cmd}"
                )

        # Extra sanity: bimmux_insolation.py --date expects MM-DD (not YYYY-MM-DD)
        if script_path.name == "bimmux_insolation.py":
            for idx, tok in enumerate(arg_tokens):
                if tok == "--date" and idx + 1 < len(arg_tokens):
                    val = arg_tokens[idx + 1]
                    if not re.fullmatch(r"\d{2}-\d{2}", val):
                        errors.append(
                            f"SKILL.md:{lineno}: bimmux_insolation.py --date expects MM-DD, got {val!r} in: {cmd}"
                        )

    assert checked >= 1, "Expected at least one `python extras/...` or `bimmux agr ...` command in skill/SKILL.md"
    assert not errors, "Invalid Python extra commands in skill/SKILL.md:\n" + "\n".join(errors)
