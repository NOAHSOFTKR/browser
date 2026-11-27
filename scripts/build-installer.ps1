# NOAHSOFT Browser 설치 프로그램 빌드.
#
# 1) 브라우저(noah-browser.exe)를 릴리스로 빌드하고
# 2) 그 파일을 넣어 설치 프로그램(noah-browser-setup.exe)을 빌드한다.
#
# 결과: target\release\noah-browser-setup.exe (파일 하나로 배포)
# 사용법: powershell -ExecutionPolicy Bypass -File scripts\build-installer.ps1

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    cargo build --release -p noah-browser
    if ($LASTEXITCODE -ne 0) { throw "noah-browser 빌드 실패 ($LASTEXITCODE)" }

    $env:NOAH_SETUP_PAYLOAD = Join-Path $root 'target\release\noah-browser.exe'
    cargo build --release -p noah-setup
    if ($LASTEXITCODE -ne 0) { throw "noah-setup 빌드 실패 ($LASTEXITCODE)" }

    $setup = Get-Item (Join-Path $root 'target\release\noah-browser-setup.exe')
    $hash = (Get-FileHash $setup.FullName -Algorithm SHA256).Hash
    Write-Host ("설치 프로그램: {0} ({1:N0} 바이트)" -f $setup.FullName, $setup.Length)
    Write-Host "SHA-256: $hash"
}
finally {
    Remove-Item Env:NOAH_SETUP_PAYLOAD -ErrorAction SilentlyContinue
    Pop-Location
}
