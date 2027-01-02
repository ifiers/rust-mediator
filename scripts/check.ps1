<#
.SYNOPSIS
One-line check: crate version, cargo fmt --check, cargo clippy -D warnings, cargo test,
cargo rustdoc -D warnings, and the doc tests once more with compile_fail error codes checked.

.DESCRIPTION
Runs, in order, stopping at the first failure:
  scripts/check-version.ps1 [-Tag <tag>]
  cargo fmt -- --check
  cargo clippy --locked --all-targets -- -D warnings
  cargo test --locked
  cargo rustdoc --locked --lib -- -D warnings
  cargo test --locked --doc   (with RUSTC_BOOTSTRAP=1)
Stable rustdoc ignores the code in compile_fail,E0277. The last step sets
RUSTC_BOOTSTRAP=1, for that step only, so a doc test failing for another reason is caught.
The rustdoc step catches doc links that do not resolve; doc tests only run code blocks.
Cargo.lock must be current: a dependency change without the updated lock fails here.
The architecture test (tests/architecture.rs) runs as part of cargo test.
Exit code is the failing step's exit code, 0 when all pass.

Keep this file ASCII-only (Windows PowerShell 5.1 reads a BOM-less .ps1 as ANSI).

.EXAMPLE
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\check.ps1
#>
[CmdletBinding()]
param([string]$Tag)

$root = Split-Path -Parent $PSScriptRoot

$steps = @(
    , @('fmt', '--', '--check')
    , @('clippy', '--locked', '--all-targets', '--', '-D', 'warnings')
    , @('test', '--locked')
    , @('rustdoc', '--locked', '--lib', '--', '-D', 'warnings')
)

Write-Host '==> check-version.ps1'
& (Join-Path $PSScriptRoot 'check-version.ps1') -Tag $Tag
if ($LASTEXITCODE -ne 0) {
    Write-Host "check: FAILED at: check-version.ps1 (exit $LASTEXITCODE)"
    exit $LASTEXITCODE
}

$bootstrap = $env:RUSTC_BOOTSTRAP
Push-Location $root
try {
    foreach ($step in $steps) {
        $line = 'cargo ' + ($step -join ' ')
        Write-Host "==> $line"
        & cargo @step
        if ($LASTEXITCODE -ne 0) {
            Write-Host "check: FAILED at: $line (exit $LASTEXITCODE)"
            exit $LASTEXITCODE
        }
    }

    Write-Host '==> cargo test --locked --doc (RUSTC_BOOTSTRAP=1)'
    $env:RUSTC_BOOTSTRAP = '1'
    & cargo test --locked --doc
    if ($LASTEXITCODE -ne 0) {
        Write-Host "check: FAILED at: compile_fail error codes (exit $LASTEXITCODE)"
        exit $LASTEXITCODE
    }
} finally {
    # In finally, so that Ctrl+C in an open session restores it too.
    $env:RUSTC_BOOTSTRAP = $bootstrap
    Pop-Location
}
Write-Host 'check: all passed (version, fmt, clippy -D warnings, test, rustdoc -D warnings, compile_fail codes)'
exit 0
