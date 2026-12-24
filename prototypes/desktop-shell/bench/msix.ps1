# Packs a folder into an unsigned MSIX and prints its size in MB.
param([string]$Folder, [string]$Exe, [string]$Out)
$ErrorActionPreference = "Stop"
$stage = "$Out.stage"
Copy-Item $Folder $stage -Recurse
Copy-Item "$PSScriptRoot/../tauri/icons/icon.png" "$stage/logo.png"
@"
<?xml version="1.0" encoding="utf-8"?>
<Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10"
  xmlns:uap="http://schemas.microsoft.com/appx/manifest/uap/windows10"
  xmlns:rescap="http://schemas.microsoft.com/appx/manifest/foundation/windows10/restrictedcapabilities">
  <Identity Name="Whim.Shell" Publisher="CN=Prototype" Version="0.0.1.0" ProcessorArchitecture="x64" />
  <Properties><DisplayName>Whim</DisplayName><PublisherDisplayName>Prototype</PublisherDisplayName><Logo>logo.png</Logo></Properties>
  <Dependencies><TargetDeviceFamily Name="Windows.Desktop" MinVersion="10.0.19041.0" MaxVersionTested="10.0.26100.0" /></Dependencies>
  <Resources><Resource Language="en-us" /></Resources>
  <Applications>
    <Application Id="Whim" Executable="$Exe" EntryPoint="Windows.FullTrustApplication">
      <uap:VisualElements DisplayName="Whim" Description="Whim" BackgroundColor="transparent" Square150x150Logo="logo.png" Square44x44Logo="logo.png" />
    </Application>
  </Applications>
  <Capabilities><rescap:Capability Name="runFullTrust" /></Capabilities>
</Package>
"@ | Set-Content "$stage/AppxManifest.xml" -Encoding utf8
$makeappx = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\makeappx.exe" | Sort-Object FullName | Select-Object -Last 1
& $makeappx.FullName pack /d $stage /p $Out /o /nv | Out-Null
if ($LASTEXITCODE -ne 0) { throw "makeappx failed" }
"{0:N1}" -f ((Get-Item $Out).Length / 1MB)
