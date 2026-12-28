# Installs CRATE for the current user, checks the result, and removes it again.
# Meant for CI: on a PC with CRATE installed it would remove that.
# usage: tools/try-setup.ps1 <crate-voice.exe>
param([Parameter(Mandatory)][string]$Program)
$ErrorActionPreference = 'Stop'
$folder = Join-Path $env:LOCALAPPDATA 'Programs\CRATE'
if (Test-Path $folder) { throw 'CRATE is installed here already' }
$setup = Join-Path ([IO.Path]::GetTempPath()) 'CRATE-Setup.exe'
Copy-Item $Program $setup
$key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\CRATE'
$menu = [Environment]::GetFolderPath('Programs')
$desktop = [Environment]::GetFolderPath('Desktop')
$links = "$desktop\CRATE.lnk", "$menu\CRATE.lnk", "$menu\CRATE test voice.lnk"

function Invoke-Program($file, $arguments) {
    $p = Start-Process $file $arguments -PassThru -Wait
    if ($p.ExitCode) { throw "$file $arguments ended with $($p.ExitCode)" }
}
function Assert($condition, $what) { if (-not $condition) { throw "Not so: $what" }; "ok: $what" }

Invoke-Program $setup '--quiet'
Assert ((Get-FileHash "$folder\crate-voice.exe").Hash -eq (Get-FileHash $setup).Hash) 'the program is installed'
Assert ((Get-Item "$folder\THIRD-PARTY.txt").Length -gt 100kb) 'licences are included'
foreach ($link in $links) {
    $target = (New-Object -ComObject WScript.Shell).CreateShortcut($link).TargetPath
    Assert ($target -eq "$folder\crate-voice.exe") "$link leads to it"
}
$entry = Get-ItemProperty $key
Assert ($entry.DisplayVersion -eq (Get-Item $setup).VersionInfo.ProductVersion) "Windows lists version $($entry.DisplayVersion)"

# As Windows does it.
$file, $arguments = $entry.QuietUninstallString -split '(?<=\.exe")\s+', 2
Invoke-Program $file.Trim('"') $arguments
Assert (-not (Test-Path $folder)) 'the folder is gone'
Assert (-not (Test-Path $key)) 'Windows no longer lists it'
foreach ($link in $links) { Assert (-not (Test-Path $link)) "$link is gone" }
