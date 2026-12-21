"""Offline draft workflow tests. All values are placeholders."""
from pathlib import Path
import runpy
import tempfile

configure = runpy.run_path("scripts/prepare-release.py")["configure"]
for runner in ["macOS", "Windows", "Linux"]:
    config = {"bundle": {}}
    exported = {}
    env = {"RUNNER_OS": runner}
    configure(env, config, exported.__setitem__)
    assert config == {"bundle": {}} and not exported
    env["FLASHER_UPDATER_PUBLIC_KEY"] = "public"
    try:
        configure(env, config, exported.__setitem__)
        raise AssertionError("Missing signing key accepted")
    except SystemExit as error:
        assert "TAURI_SIGNING_PRIVATE_KEY" in str(error)
    env["TAURI_SIGNING_PRIVATE_KEY"] = "private"
    if runner == "Windows":
        env["SIGNING_THUMBPRINT"] = "1234"
    with tempfile.TemporaryDirectory() as tmp:
        if runner == "macOS":
            env["RUNNER_TEMP"] = tmp
            for key in ["CERTIFICATE", "CERTIFICATE_PASSWORD", "SIGNING_IDENTITY",
                        "API_ISSUER", "API_KEY", "API_PRIVATE_KEY"]:
                env["APPLE_" + key] = "placeholder"
        configure(env, config, exported.__setitem__)
        assert config["bundle"]["createUpdaterArtifacts"]
        assert config["plugins"]["updater"] == {"pubkey": "public", "requireSignedVersion": True}
        assert exported["TAURI_SIGNING_PRIVATE_KEY"] == "private"
        assert "private" not in str(config)
        if runner == "macOS":
            assert Path(exported["APPLE_API_KEY_PATH"]).read_text() == "placeholder"
        if runner == "Windows":
            assert config["bundle"]["windows"]["certificateThumbprint"] == "1234"
print("Unsigned drafts, incomplete key rejection and three platform configurations passed")
