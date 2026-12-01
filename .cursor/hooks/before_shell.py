#!/usr/bin/env python3
"""Classify a shell command before Cursor runs it.

This hook is not NixPlane's authorization boundary. Admission and activation
policy stay on the Hub.
"""

import json
import re
import sys

LOCAL_TASKS = (
    "fmt-check",
    "test",
    "rust-test-pkgs",
    "fmt",
    "lint",
    "ci",
    "deny",
    "nxi-f-matrix",
    "host-fundamentals",
    "install-contract",
)
DISCOVERY = {
    "nxr",
    "nxr list",
    "nxr --help",
    "nxr -h",
    "nxr --version",
    "nxr -V",
    "nxr task",
    "nxr task --help",
    "nxr task -h",
}


def deny(agent_message: str) -> dict:
    return {
        "permission": "deny",
        "user_message": "This command was blocked by the project shell hook.",
        "agent_message": agent_message,
    }


def ask(agent_message: str) -> dict:
    return {
        "permission": "ask",
        "user_message": "Confirm this command before it runs.",
        "agent_message": agent_message,
    }


def fleet_activation(text: str) -> bool:
    """Deny a fleet switch. Naming SYS-5 in a path, check, or SSH target is not one."""
    if re.search(r"hub-update|fabric-sync", text, re.IGNORECASE):
        return True
    return bool(
        re.search(r"\bnixos-rebuild\b|\bdeploy-rs\b|\bdeploy\b", text)
        and re.search(r"hub|sys-?5|nixdev|gmkdev", text, re.IGNORECASE)
    )


def generation_switch(text: str) -> bool:
    return "switch-to-configuration" in text


def trust_mutation(text: str) -> bool:
    """An agent must not approve or rewrite its own project trust."""
    if "trusted-projects.json" in text:
        return True
    return bool(
        re.search(
            r"(^|[;&|`(]\s*)nxr\s+trust\s+(approve-policy|add|revoke)\b",
            text,
        )
    )


def is_compound(text: str) -> bool:
    """A second command must not inherit the first command's permission."""
    if any(token in text for token in (";", "&&", "||", "`", "$(")):
        return True
    without_or = text.replace("||", "")
    return "|" in without_or


def isolated_package_cargo(text: str) -> bool:
    """Parent filtered fmt/test against a /tmp target. Workers stay denied elsewhere."""
    if re.search(r"\bnix\s+(build|develop)\b", text):
        return False
    if re.search(r"(^|[;&|`(]\s*)rustup\b", text):
        return False
    match = re.search(r"CARGO_TARGET_DIR=(/tmp/[^\s;&|`$]+)", text)
    if match is None:
        return False
    target = match.group(1)
    if target.startswith("/tmp/../") or "/../" in target or not target.startswith("/tmp/"):
        return False
    if not re.search(r"(^|[;&|`(\s])\s*cargo\s+(test|fmt)\b", text):
        return False
    return bool(re.search(r"(^|\s)-p(\s|=)", text))


def local_nxr_task(text: str) -> bool:
    if is_compound(text):
        return False
    match = re.fullmatch(r"nxr task (\S+)(?:\s+.*)?", text)
    return bool(match and match.group(1) in LOCAL_TASKS)


def allowed_task_chain(text: str) -> bool:
    """Every segment is an allowlisted task. A cargo or shell segment still asks."""
    if any(token in text for token in (";", "||", "|", "`", "$(")):
        return False
    parts = [part.strip() for part in text.split("&&")]
    if len(parts) < 2 or any(not part for part in parts):
        return False
    return all(part in DISCOVERY or local_nxr_task(part) for part in parts)


def allowed_discovery_page(text: str) -> bool:
    """nxr list piped to head. A pipe to another command still asks."""
    return bool(
        re.fullmatch(
            r"(?:nxr list|nxr task|nxr --help|nxr -h|nxr --version|nxr -V|nxr)\s*\|\s*head(?:\s+-n)?\s+-?\d+",
            text,
        )
    )


def without_quoted(text: str) -> str:
    """A quoted ssh script is not a local cargo or nix invocation."""
    return re.sub(
        r"""'(?:\\.|[^'])*'|"(?:\\.|[^"])*"|`(?:\\.|[^`])*`""",
        " ",
        text,
    )


def allowed_cargo_dev(text: str) -> bool:
    """cargo test, fmt, or check. A chain is allowed only when every segment is one of those."""
    body = re.sub(r"^\s*unset\s+RUSTUP_TOOLCHAIN\s*;\s*", "", text.strip())
    if any(token in body for token in (";", "||", "|", "`", "$(")):
        return False
    parts = [part.strip() for part in body.split("&&")]
    if not parts or any(not part for part in parts):
        return False
    return all(re.match(r"cargo\s+(test|fmt|check)\b", part) for part in parts)


def confirms_nix(text: str) -> bool:
    """nix develop asks. nix build asks unless every output is a flake check."""
    if re.search(r"(^|[;&|`(]\s*)nix\s+develop\b", text):
        return True
    for segment in re.split(r"&&|\|\||[;|]", text):
        if not re.search(r"(?:^|\s)nix\s+build\b", segment):
            continue
        outputs = re.findall(r"\S+#\S+", segment)
        if not outputs or any("#checks." not in output for output in outputs):
            return True
    return False


def decide(command: str) -> dict:
    text = command.strip()
    if re.search(r"(^|[;&|`(]\s*)rustup\b", text) or re.search(
        r"PATH=[^;&|]*(\.cargo/bin|/\.rustup)", text
    ):
        return deny("Do not prepend ~/.cargo/bin or ~/.rustup. Discover the task with nxr list.")
    if fleet_activation(text):
        return deny(
            "Do not activate SYS-5, staging, Hub 6420, nixdev, or gmkdev from an automatic task."
        )
    if trust_mutation(text):
        return deny(
            "Do not change project trust or approve an execution policy from an automatic task."
        )
    if generation_switch(text):
        return ask(
            "This switches a NixOS generation. Confirm the prepared closure before it activates."
        )
    if (
        text in DISCOVERY
        or local_nxr_task(text)
        or allowed_task_chain(text)
        or allowed_discovery_page(text)
    ):
        return {"permission": "allow"}
    if isolated_package_cargo(text):
        return {"permission": "allow"}
    if text == "nxr" or text.startswith("nxr "):
        return ask(
            "This nxr command is not a known local check. Confirm it before it changes local or remote state."
        )
    local = without_quoted(text)
    if allowed_cargo_dev(local):
        return {"permission": "allow"}
    if re.search(r"(^|[;&|`(\s])\s*cargo\b", local) or confirms_nix(local):
        return ask(
            "Prefer nxr list and nxr task. cargo, nix build, and nix develop need confirmation."
        )
    return {"permission": "allow"}


def main() -> int:
    raw = sys.stdin.read()
    try:
        payload = json.loads(raw) if raw.strip() else {}
    except json.JSONDecodeError:
        json.dump(
            deny("The shell hook could not read its input, so the command was not run."),
            sys.stdout,
        )
        sys.stdout.write("\n")
        return 0
    if not isinstance(payload, dict):
        json.dump(deny("The shell hook received an unexpected payload."), sys.stdout)
        sys.stdout.write("\n")
        return 0
    command = payload.get("command") or ""
    json.dump(decide(command), sys.stdout)
    sys.stdout.write("\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
