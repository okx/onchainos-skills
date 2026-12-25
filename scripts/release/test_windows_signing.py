"""Isolated release gate regression tests; requires PowerShell 7 and PyYAML.

Run: PWSH=/path/to/pwsh python -m unittest discover -s scripts/release -v
No signing service, GitHub upload, or formal release is invoked.
"""

import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

import yaml


ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/release/windows-signing.ps1"
WORKFLOW = ROOT / ".github/workflows/release.yml"
TARGETS = ("x86_64-pc-windows-msvc", "i686-pc-windows-msvc", "aarch64-pc-windows-msvc")
PUBLISHER = "OKX Global Holding Company Limited"
THUMBPRINT = "A1" * 20
SECRET = "credential-redaction-test-sentinel"

# Only the OS-specific Authenticode provider is replaced. DN parsing uses the
# real .NET X500DistinguishedName implementation; java is a real native process.
RUNNER = r"""
$ErrorActionPreference = 'Stop'
$fixture = Get-Content -LiteralPath $env:FIXTURE -Raw | ConvertFrom-Json
function Get-AuthenticodeSignature {
    param($LiteralPath, $ErrorAction)
    if ($fixture.verifier -eq 'error') { throw $env:SM_API_KEY }
    if ($fixture.verifier -eq 'null') { return $null }
    if ($fixture.verifier -eq 'unknown') { return [pscustomobject]@{} }
    $certificate = $null
    if ($fixture.verifier -ne 'no-certificate') {
        $certificate = [pscustomobject]@{
            SubjectName = [System.Security.Cryptography.X509Certificates.X500DistinguishedName]::new($fixture.subject)
            Thumbprint = $fixture.thumbprint
        }
    }
    return [pscustomobject]@{ Status = $fixture.status; SignerCertificate = $certificate }
}
$env:INPUTS_OUTCOME = 'skipped'
$env:SIGN_OUTCOME = 'skipped'
$env:VERIFY_OUTCOME = 'skipped'
foreach ($stage in $fixture.stages) {
    & $env:GATE_SCRIPT -Stage $stage -Target $fixture.target -BinaryPath $env:BINARY -JsignPath $env:JSIGN
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    switch ($stage) {
        'Inputs' { $env:INPUTS_OUTCOME = 'success' }
        'Sign' { $env:SIGN_OUTCOME = 'success' }
        'Verify' { $env:VERIFY_OUTCOME = 'success' }
    }
}
if ($fixture.pipeline) {
    & $env:UPLOAD_GUARD
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    # A local upload ledger replaces the external upload-artifact action.
    [IO.File]::WriteAllText($env:UPLOAD_RECORD, $env:BINARY)
}
"""


class WindowsSigningTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.pwsh = os.environ.get("PWSH") or shutil.which("pwsh")
        if not cls.pwsh:
            raise RuntimeError("PowerShell 7 is required; set PWSH to its executable")
        cls.workflow = yaml.safe_load(WORKFLOW.read_text())
        cls.records = []

    @classmethod
    def tearDownClass(cls):
        record_path = os.environ.get("VERIFICATION_RECORD")
        if record_path:
            Path(record_path).write_text(json.dumps(cls.records, indent=2) + "\n")

    def run_gate(self, target=TARGETS[0], **changes):
        fixture = dict(
            stages=["Inputs", "Sign", "Verify"], target=target, verifier="valid",
            status="Valid", subject=f"CN={PUBLISHER}, O={PUBLISHER}",
            thumbprint=THUMBPRINT, key=SECRET, cert_b64="aXNvbGF0ZWQtY2VydA==",
            cert_password=SECRET, cert_id="fixture-id", thumbprint_secret=THUMBPRINT,
            sign_exit=0, binary=True, certificate_file=True, tool=True, pipeline=False,
        )
        fixture.update(changes)
        with tempfile.TemporaryDirectory(prefix="windows-gate-") as directory:
            temp = Path(directory)
            binary = temp / f"onchainos-{target}.exe"
            if fixture["binary"]:
                binary.write_bytes(b"isolated executable fixture")
            jar = temp / "jsign.jar"
            if fixture["tool"]:
                jar.write_bytes(b"isolated signing tool fixture")
            certificate = temp / "isolated-cert.p12"
            if fixture["certificate_file"]:
                certificate.write_bytes(b"isolated certificate fixture")
            # Exercise native exit codes and redaction, without contacting DigiCert.
            if os.name == "nt":
                java = temp / "java.cmd"
                java.write_text(
                    "@echo off\r\n"
                    "echo %SM_API_KEY%\r\n"
                    "echo %SM_API_KEY% 1>&2\r\n"
                    'echo signed>"%SIGN_RECORD%"\r\n'
                    "exit /b %SIGN_EXIT%\r\n"
                )
            else:
                java = temp / "java"
                java.write_text(
                    '#!/bin/sh\n'
                    'echo "$SM_API_KEY"\n'
                    'echo "$SM_API_KEY" >&2\n'
                    'echo signed > "$SIGN_RECORD"\n'
                    'exit "$SIGN_EXIT"\n'
                )
                java.chmod(0o755)
            runner = temp / "runner.ps1"
            runner.write_text(RUNNER)
            guard = temp / "guard.ps1"
            guard.write_text(next(step["run"] for step in self.workflow["jobs"]["build"]["steps"]
                                  if step.get("name") == "Require completed Windows signing and verification"))
            fixture_file = temp / "fixture.json"
            fixture_file.write_text(json.dumps(fixture))
            env = os.environ.copy()
            env.update(
                FIXTURE=str(fixture_file), GATE_SCRIPT=str(SCRIPT), BINARY=str(binary),
                JSIGN=str(jar), SM_CLIENT_CERT_FILE=str(certificate),
                SIGN_RECORD=str(temp / "signed"), SIGN_EXIT=str(fixture["sign_exit"]),
                UPLOAD_GUARD=str(guard), UPLOAD_RECORD=str(temp / "uploaded"),
                BIN_NAME="onchainos", TARGET=target,
                PATH=str(temp) + os.pathsep + env.get("PATH", ""),
            )
            for name, value in (("SM_API_KEY", fixture["key"]),
                                ("SM_CLIENT_CERT_FILE_B64", fixture["cert_b64"]),
                                ("SM_CLIENT_CERT_PASSWORD", fixture["cert_password"]),
                                ("SM_CERTIFICATE_ID", fixture["cert_id"]),
                                ("SM_CODE_SIGNING_CERT_SHA1_HASH", fixture["thumbprint_secret"])):
                if value is None:
                    env.pop(name, None)
                else:
                    env[name] = value
            result = subprocess.run(
                [self.pwsh, "-NoLogo", "-NoProfile", "-File", str(runner)],
                env=env, text=True, capture_output=True, timeout=30,
            )
            log = result.stdout + result.stderr
            self.assertNotIn(SECRET, log)
            self.last_upload = (temp / "uploaded").read_text() if (temp / "uploaded").exists() else None
            self.records.append(dict(target=target, stages=fixture["stages"],
                                     verifier=fixture["verifier"], status=fixture["status"],
                                     pipeline=fixture["pipeline"], exit_code=result.returncode,
                                     uploaded_file=Path(self.last_upload).name if self.last_upload else None,
                                     signed=(temp / "signed").exists(), redacted_log=log))
            return result.returncode, log, (temp / "signed").exists()

    def assert_blocked(self, target=TARGETS[0], stage="Verify", **changes):
        code, log, signed = self.run_gate(target, **changes)
        self.assertNotEqual(code, 0, log)
        self.assertIn("::error::", log)
        self.assertIn(f"target={target}", log)
        self.assertIn(f"stage={stage}", log)
        self.assertIn(f"onchainos-{target}.exe", log)
        self.assertIn("reason=", log)
        return signed

    def test_all_architectures_pass(self):
        for target in TARGETS:
            with self.subTest(target=target):
                code, log, signed = self.run_gate(target, pipeline=True)
                self.assertEqual(code, 0, log)
                self.assertTrue(signed)
                self.assertTrue(self.last_upload.endswith(f"onchainos-{target}.exe"))
                self.assertIn("Authenticode publisher and thumbprint verified", log)

    def test_missing_and_blank_keys_block_before_signing(self):
        for target in TARGETS:
            for key in (None, "", " \t\n "):
                with self.subTest(target=target, key=key):
                    self.assertFalse(self.assert_blocked(target, stage="Inputs", key=key))

    def test_missing_digicert_inputs_block_before_signing(self):
        for field in ("cert_b64", "cert_password", "cert_id"):
            for value in (None, "", " \t\n "):
                with self.subTest(field=field, value=value):
                    self.assertFalse(self.assert_blocked(stage="Inputs", **{field: value}))
        for cert_b64 in ("not-base64!", "%%%="):
            with self.subTest(cert_b64=cert_b64):
                self.assertFalse(self.assert_blocked(stage="Inputs", cert_b64=cert_b64))

    def test_native_sign_failure_blocks_verification(self):
        for target in TARGETS:
            with self.subTest(target=target):
                code, log, signed = self.run_gate(target, sign_exit=19, pipeline=True)
                self.assertNotEqual(code, 0, log)
                self.assertIn("stage=Sign", log)
                self.assertIn("Signing tool failed with exit code 19", log)
                self.assertTrue(signed)
                self.assertIsNone(self.last_upload)

    def test_missing_binary_and_signer_tool(self):
        for changes in ({"binary": False}, {"certificate_file": False}, {"tool": False}):
            with self.subTest(changes=changes):
                self.assertFalse(self.assert_blocked(stage="Sign", **changes))
        self.assert_blocked(stages=["Verify"], binary=False)

    def test_invalid_absent_and_error_verification(self):
        for target in TARGETS:
            for status in ("NotSigned", "HashMismatch", "NotTrusted", "UnknownError", "", None):
                with self.subTest(target=target, status=status):
                    self.assert_blocked(target, stages=["Verify"], status=status)
        for verifier in ("null", "unknown", "error", "no-certificate"):
            with self.subTest(verifier=verifier):
                self.assert_blocked(stages=["Verify"], verifier=verifier)

    def test_publisher_requires_exact_cn_and_organization(self):
        subjects = (
            f"CN=Other, O={PUBLISHER}", f"CN={PUBLISHER}, O=Other",
            f"CN={PUBLISHER} Impostor, O={PUBLISHER}",
            f"CN={PUBLISHER}, OU={PUBLISHER}", f"O={PUBLISHER}",
            f"CN={PUBLISHER.lower()}, O={PUBLISHER}",
            f"CN={PUBLISHER}, CN=Other, O={PUBLISHER}",
            f"CN={PUBLISHER}, O={PUBLISHER}, O=Other",
            f'CN="Other, CN={PUBLISHER}", O={PUBLISHER}',
            f'OU="Other\nCN={PUBLISHER}\nO={PUBLISHER}\nEnd"',
        )
        for subject in subjects:
            with self.subTest(subject=subject):
                self.assert_blocked(stages=["Verify"], subject=subject)

    def test_code_signing_thumbprint_secret_missing_malformed_and_mismatched(self):
        for secret in (None, "", " \t\n", "not-a-thumbprint", THUMBPRINT[:-1], THUMBPRINT + "A"):
            with self.subTest(secret=secret):
                code, log, signed = self.run_gate(thumbprint_secret=secret, pipeline=True)
                self.assertNotEqual(code, 0, log)
                self.assertIn("stage=Inputs", log)
                self.assertFalse(signed)
                self.assertIsNone(self.last_upload)
        code, log, signed = self.run_gate(thumbprint_secret="B2" * 20, pipeline=True)
        self.assertNotEqual(code, 0, log)
        self.assertIn("stage=Verify", log)
        self.assertTrue(signed)
        self.assertIsNone(self.last_upload)
        self.assertFalse(self.assert_blocked(stages=["Verify"], thumbprint_secret=None))

    def test_code_signing_thumbprint_secret_normalization(self):
        code, log, _ = self.run_gate(thumbprint_secret=f" {THUMBPRINT.lower()}\n")
        self.assertEqual(code, 0, log)
        for thumbprint in ("B2" * 20, "", None, "unknown"):
            with self.subTest(thumbprint=thumbprint):
                self.assert_blocked(stages=["Verify"], thumbprint=thumbprint)

    def test_sign_stage_does_not_consume_thumbprint_secret(self):
        code, log, signed = self.run_gate(stages=["Sign"], thumbprint_secret=None)
        self.assertEqual(code, 0, log)
        self.assertTrue(signed)

    def test_workflow_wires_every_windows_architecture_to_upload_gate(self):
        build = self.workflow["jobs"]["build"]
        windows = [row["target"] for row in build["strategy"]["matrix"]["include"]
                   if row["os"].startswith("windows")]
        self.assertEqual(windows, list(TARGETS))
        self.assertNotIn("continue-on-error", build)
        steps = build["steps"]
        by_id = {step["id"]: step for step in steps if "id" in step}
        expected = {"windows_signing_inputs": "Inputs", "windows_sign": "Sign", "windows_verify": "Verify"}
        input_env = by_id["windows_signing_inputs"]["env"]
        for secret in ("SM_API_KEY", "SM_CLIENT_CERT_FILE_B64", "SM_CLIENT_CERT_PASSWORD", "SM_CERTIFICATE_ID"):
            self.assertIn(f"secrets.{secret}", input_env[secret])
        verify_env = by_id["windows_verify"]["env"]
        self.assertEqual(input_env["SM_CODE_SIGNING_CERT_SHA1_HASH"], "${{ secrets.SM_CODE_SIGNING_CERT_SHA1_HASH }}")
        self.assertEqual(verify_env["SM_CODE_SIGNING_CERT_SHA1_HASH"], "${{ secrets.SM_CODE_SIGNING_CERT_SHA1_HASH }}")
        self.assertNotIn("SM_CODE_SIGNING_CERT_SHA1_HASH", by_id["windows_sign"]["env"])
        setup = next(step for step in steps if step.get("name") == "Setup DigiCert certificate")
        self.assertIn("$certBytes.Length -eq 0", setup["run"])
        self.assertIn("Add-Type -AssemblyName System.Formats.Asn1", SCRIPT.read_text())
        self.assertIn("#Requires -Version 7.2", SCRIPT.read_text())
        upload = next(step for step in steps if step.get("uses", "").startswith("actions/upload-artifact@"))
        for step_id, stage in expected.items():
            step = by_id[step_id]
            self.assertIn(f"-Stage {stage}", step["run"])
            self.assertIn("-BinaryPath \"${env:BIN_NAME}-${env:TARGET}.exe\"", step["run"])
            self.assertIn("runner.os == 'Windows'", step["if"])
            self.assertNotIn("SM_API_KEY", step["if"])
            self.assertNotIn("continue-on-error", step)
            self.assertLess(steps.index(step), steps.index(upload))
            self.assertIn(f"steps.{step_id}.outcome == 'success'", upload["if"])
        self.assertIn("success()", upload["if"])
        self.assertIn("format('{0}-{1}.exe'", upload["with"]["path"])
        self.assertIn("'error'", upload["with"]["if-no-files-found"])
        self.assertNotIn("WINDOWS_SIGNING_CERT_THUMBPRINTS", str(build))
        self.assertNotIn("vars.WINDOWS_SIGNING_CERT_THUMBPRINTS", WORKFLOW.read_text())
        for step in steps:
            self.assertNotIn("::warning::", step.get("run", ""))

    def test_actual_skipped_step_guard_blocks_upload(self):
        steps = self.workflow["jobs"]["build"]["steps"]
        guard = next(step for step in steps if step.get("name") == "Require completed Windows signing and verification")
        for outcome_name in ("INPUTS_OUTCOME", "SIGN_OUTCOME", "VERIFY_OUTCOME"):
            for outcome in ("skipped", "failure", "cancelled", ""):
                with self.subTest(step=outcome_name, outcome=outcome):
                    env = os.environ.copy()
                    env.update(INPUTS_OUTCOME="success", SIGN_OUTCOME="success", VERIFY_OUTCOME="success",
                               TARGET=TARGETS[0], BIN_NAME="onchainos")
                    env[outcome_name] = outcome
                    result = subprocess.run([self.pwsh, "-NoProfile", "-Command", guard["run"]],
                                            env=env, capture_output=True, text=True, timeout=30)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn("stage=Upload", result.stdout)
        self.assert_blocked(stage="Upload", stages=["Inputs", "Verify"], pipeline=True)
        self.assertIsNone(self.last_upload)
        self.assert_blocked(stage="Upload", stages=["Inputs", "Sign"], pipeline=True)
        self.assertIsNone(self.last_upload)

    def test_aggregate_release_requires_successful_build(self):
        jobs = self.workflow["jobs"]
        self.assertIn("build", jobs["checksums"]["needs"])
        self.assertIn("checksums", jobs["commit-and-tag"]["needs"])
        self.assertIn("checksums", jobs["release"]["needs"])
        self.assertIn("commit-and-tag", jobs["release"]["needs"])
        for name in ("checksums", "commit-and-tag", "release"):
            self.assertNotIn("if", jobs[name])  # Default success() enforces needs.
            self.assertNotIn("continue-on-error", jobs[name])
        # Record isolated orchestration outcomes, never create a formal release.
        for result in ("success", "failure", "skipped", "cancelled"):
            outcomes = {"build": result, "download-signed-macos": "success", "validate": "success"}
            for name in ("checksums", "commit-and-tag", "release"):
                outcomes[name] = "success" if all(outcomes[need] == "success" for need in jobs[name]["needs"]) else "skipped"
            self.assertEqual(outcomes["release"], "success" if result == "success" else "skipped")

    def test_isolated_matrix_upload_and_release_records(self):
        jobs = self.workflow["jobs"]
        for failure in ({}, {"sign_exit": 7}, {"status": "HashMismatch"},
                        {"thumbprint_secret": "B2" * 20},
                        {"stages": ["Inputs", "Verify"]}, {"stages": ["Inputs", "Sign"]}):
            with self.subTest(failure=failure):
                uploads, results = [], []
                for target in TARGETS:
                    code, _, _ = self.run_gate(target, pipeline=True,
                                               **(failure if target == TARGETS[0] else {}))
                    results.append(code)
                    if self.last_upload:
                        uploads.append(Path(self.last_upload).name)
                expected = [f"onchainos-{target}.exe" for target in (TARGETS[1:] if failure else TARGETS)]
                self.assertEqual(uploads, expected)
                outcomes = {"build": "failure" if any(results) else "success",
                            "download-signed-macos": "success", "validate": "success"}
                for name in ("checksums", "commit-and-tag", "release"):
                    outcomes[name] = "success" if all(outcomes[need] == "success" for need in jobs[name]["needs"]) else "skipped"
                self.assertEqual(outcomes["release"], "skipped" if failure else "success")
                self.records.append(dict(simulated_matrix=True, uploads=uploads, job_outcomes=outcomes))


if __name__ == "__main__":
    unittest.main()
