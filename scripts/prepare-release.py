"""Set up optional signing only on tagged, draft builds on hosted runners."""
import json
import os
from pathlib import Path
import secrets


def configure(env, config, export):
    def group(*keys):
        if not any(env.get(k) for k in keys):
            return False
        missing = [k for k in keys if not env.get(k)]
        if missing:
            raise SystemExit("Signing configuration missing " + ", ".join(missing))
        return True

    if group("FLASHER_UPDATER_PUBLIC_KEY", "TAURI_SIGNING_PRIVATE_KEY"):
        config["bundle"]["createUpdaterArtifacts"] = True
        config["plugins"] = {"updater": {"pubkey": env["FLASHER_UPDATER_PUBLIC_KEY"].strip(),
                                        "requireSignedVersion": True}}
        for key in ("FLASHER_UPDATER_PUBLIC_KEY", "TAURI_SIGNING_PRIVATE_KEY",
                    "TAURI_SIGNING_PRIVATE_KEY_PASSWORD"):
            export(key, env.get(key, ""))

    if env["RUNNER_OS"] == "macOS":
        keys = ("APPLE_CERTIFICATE", "APPLE_CERTIFICATE_PASSWORD", "APPLE_SIGNING_IDENTITY",
                "APPLE_API_ISSUER", "APPLE_API_KEY")
        if group(*keys, "APPLE_API_PRIVATE_KEY"):
            path = Path(env["RUNNER_TEMP"]) / "notary.p8"
            path.touch(mode=0o600, exist_ok=False)
            path.write_text(env["APPLE_API_PRIVATE_KEY"])
            export("APPLE_API_KEY_PATH", str(path))
            for key in keys:
                export(key, env[key])
    elif env["RUNNER_OS"] == "Windows" and env.get("SIGNING_THUMBPRINT"):
        config["bundle"]["windows"] = {
            "certificateThumbprint": env["SIGNING_THUMBPRINT"],
            "digestAlgorithm": "sha256",
            "timestampUrl": "http://timestamp.digicert.com",
            "tsp": True,
        }


def export_var(key, value):
    delimiter = secrets.token_hex(32)
    with open(os.environ["GITHUB_ENV"], "a", encoding="utf-8", newline="\n") as out:
        out.write(f"{key}<<{delimiter}\n{value}\n{delimiter}\n")


if __name__ == "__main__":
    config_path = Path("src-tauri/tauri.release.conf.json")
    version = json.loads(Path("src-tauri/tauri.conf.json").read_text(encoding="utf-8"))["version"]
    if os.environ["GITHUB_REF_NAME"] != f"v{version}":
        raise SystemExit("Tag and app version must match")
    config = json.loads(config_path.read_text())
    configure(os.environ, config, export_var)
    config_path.write_text(json.dumps(config))
