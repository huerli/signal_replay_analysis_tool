# Keep this version aligned with the release workflow.
$ErrorActionPreference = 'Stop'
$rustVersion = '1.99.0'
Set-Location (Split-Path -Parent $PSScriptRoot)
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
$env:PATH = "$(Join-Path $cargoHome 'bin');$env:PATH"

try {
    # Rust MSVC builds require the Visual C++ toolchain and a Windows SDK.
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    $vsPath = if (Test-Path $vswhere) {
        & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    }
    if (-not $vsPath) {
        if (-not (Get-Command winget -ErrorAction SilentlyContinue)) {
            throw 'Install Windows App Installer (winget), then run start-rust.cmd again to install Visual C++ Build Tools.'
        }
        Write-Host 'Installing Visual C++ Build Tools and Windows SDK. Accept the Windows administrator prompt.'
        & winget install --id Microsoft.VisualStudio.2022.BuildTools --exact --source winget --accept-source-agreements --accept-package-agreements --override '--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended'
        if ($LASTEXITCODE -ne 0) { throw "Build Tools installation failed ($LASTEXITCODE)." }
        $vsPath = if (Test-Path $vswhere) {
            & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
        }
        if (-not $vsPath) { throw 'Build Tools are not available yet. Restart Windows if requested and run start-rust.cmd again.' }
    }
    if (-not (Get-Command rustup -ErrorAction SilentlyContinue)) {
        [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
        $installer = Join-Path ([IO.Path]::GetTempPath()) ("rustup-init-{0}.exe" -f [guid]::NewGuid())
        try {
            Write-Host 'Installing rustup and Rust toolchain...'
            Invoke-WebRequest -UseBasicParsing 'https://win.rustup.rs/x86_64' -OutFile $installer
            & $installer -y --profile minimal --default-host x86_64-pc-windows-msvc --default-toolchain $rustVersion
            if ($LASTEXITCODE -ne 0) { throw "Rust installation failed ($LASTEXITCODE)." }
        } finally {
            Remove-Item $installer -Force -ErrorAction SilentlyContinue
        }
    }
    & rustup toolchain install $rustVersion --profile minimal
    if ($LASTEXITCODE -ne 0) { throw "Rust toolchain setup failed ($LASTEXITCODE)." }
    & cargo "+$rustVersion" run --manifest-path rust/Cargo.toml --release --locked -p signal-route-analyzer -- @args
    exit $LASTEXITCODE
} catch {
    Write-Error $_ -ErrorAction Continue
    exit 1
}
