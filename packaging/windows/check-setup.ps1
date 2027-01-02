# Installs, updates and removes N4TSULINK the way a user does. It changes the account that it runs
# in, so it is only for the machines that GitHub throws away afterwards.
param([string]$Setup, [string]$Version)
$ErrorActionPreference = "Stop"
if (-not $env:GITHUB_ACTIONS) { throw "This is only for GitHub's machines" }
Add-Type -AssemblyName System.Windows.Forms, System.Drawing

$releases = "https://github.com/YAKITORIHOSHI/N4TSULINK/releases/download"
$app = "$env:LOCALAPPDATA\Programs\N4TSULINK\N4TSULINK.exe"
$settings = "$env:APPDATA\n4tsulink\config"
$shortcut = "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\N4TSULINK.lnk"
$run = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
$choices = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run"
$listed = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\N4TSULINK_is1"
$downloads = "$env:USERPROFILE\Downloads\n4tsulink check"

function Save-Screen($name) {
  $size = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds.Size
  $picture = New-Object System.Drawing.Bitmap $size.Width, $size.Height
  [System.Drawing.Graphics]::FromImage($picture).CopyFromScreen(0, 0, 0, 0, $size)
  $picture.Save("$pwd/window-setup-$name.png")
}
function Confirm-That($what, $is) {
  if (-not $is) { Save-Screen failed; throw "Not so: $what" }
  Write-Host "OK: $what"
}
function Wait-Until($what, $seconds, [scriptblock]$is) {
  $until = (Get-Date).AddSeconds($seconds)
  while (-not (& $is) -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 300 }
  Confirm-That $what (& $is)
}
# Every N4TSULINK that runs, whatever its file is called.
function Get-Copies { @(Get-Process | Where-Object { $_.Description -eq "N4TSULINK" }) }
function Test-Window($path) {
  [bool](Get-Copies | Where-Object { $_.Path -eq $path -and $_.MainWindowTitle -eq "N4TSULINK" })
}
function Start-And-Wait($path, [string[]]$words) {
  $started = Start-Process $path $words -PassThru
  # Without this, the exit code can get lost.
  $null = $started.Handle
  if (-not $started.WaitForExit(90000)) { Save-Screen failed; throw "$path did not end" }
  $started.ExitCode
}
function Install { Start-And-Wait $Setup "/VERYSILENT", "/SUPPRESSMSGBOXES", "/LOG=$pwd\setup.log" }

# Someone has used the single file of an older version until now.
if (Test-Path $settings) { Remove-Item $settings -Recurse }
New-Item -ItemType Directory -Force $downloads | Out-Null
$old = "$downloads\my tool.exe"
Invoke-WebRequest "$releases/v0.2.3/N4TSULINK-windows-x64.exe" -OutFile $old
Copy-Item $Setup "$downloads\setup.exe"
$Setup = "$downloads\setup.exe"
Start-Process $old
Wait-Until "0.2.3 opens from its single file" 60 { Test-Window $old }
if (-not (Test-Path $run)) { New-Item $run -Force | Out-Null }
Set-ItemProperty $run N4TSULINK "`"$old`" start"
Set-Content "$settings\online" "" -NoNewline
$secret = Get-Content "$settings\secret"

Confirm-That "Setup ends well" ((Install) -eq 0)
Wait-Until "the installed copy runs again" 30 { (Get-Copies).Path -eq $app }
Confirm-That "it is the only copy" ((Get-Copies).Count -eq 1)
Confirm-That "the link is the same" ((Get-Content "$settings\secret") -eq $secret)
Confirm-That "it goes back online by itself" (Test-Path "$settings\online")
Confirm-That "it starts at sign-in from its new place" ((Get-ItemProperty $run).N4TSULINK -eq "`"$app`" start")
Confirm-That "Windows lists this version" ((Get-ItemProperty $listed).DisplayVersion -eq $Version)
Confirm-That "it has an entry in the Start menu" (Test-Path $shortcut)

# The downloaded files are not needed any more.
Remove-Item $old
Move-Item $Setup "$pwd\again.exe"
$Setup = "$pwd\again.exe"
Confirm-That "the copy that runs can be closed" ((Start-And-Wait $app "close") -eq 0)
Confirm-That "then there is none" ((Start-And-Wait $app "close") -eq 3)
Start-Process $shortcut
Wait-Until "it opens from the Start menu without the downloads" 60 { Test-Window $app }
Start-Sleep 2
Save-Screen start-menu

# Setup also replaces a copy that an app on this computer uses.
$asked = New-Object System.Diagnostics.ProcessStartInfo $app, "stdio"
$asked.UseShellExecute = $false
$asked.RedirectStandardInput = $asked.RedirectStandardOutput = $true
$stdio = [System.Diagnostics.Process]::Start($asked)
Start-Sleep 2
Confirm-That "an app uses it too" ((Get-Copies).Count -eq 2)
Confirm-That "Setup runs over an open copy" ((Install) -eq 0)
Confirm-That "the app's copy has ended" $stdio.HasExited
Wait-Until "only the new copy runs" 30 { $copies = Get-Copies; $copies.Count -eq 1 -and $copies[0].Path -eq $app }
Start-And-Wait $app "close" | Out-Null

# An older version in the same place updates itself from GitHub.
Invoke-WebRequest "$releases/v0.2.2/N4TSULINK-windows-x64.exe" -OutFile $app
$newest = Invoke-RestMethod "https://api.github.com/repos/YAKITORIHOSHI/N4TSULINK/releases/latest" -Headers @{ Authorization = "Bearer $env:GH_TOKEN" }
$file = $newest.assets | Where-Object name -eq "N4TSULINK-windows-x64.exe"
# GitHub limits how often its machines may ask without an account.
foreach ($try in 1..4) {
  $code = Start-And-Wait $app "update"
  if ($code -eq 0) { break }
  Start-Sleep 15
}
$digest = "sha256:" + (Get-FileHash $app -Algorithm SHA256).Hash.ToLower()
Confirm-That "0.2.2 updates itself to $($newest.tag_name) where it is installed" ($digest -eq $file.digest)
Confirm-That "Setup runs over it" ((Install) -eq 0)

# After an update by itself, the list of apps shows the version that runs.
Set-ItemProperty $listed DisplayVersion 0.0.1
Start-Process $app
Wait-Until "the list of apps follows the version" 60 { (Get-ItemProperty $listed).DisplayVersion -eq $Version }
Wait-Until "it opens again" 60 { Test-Window $app }

$uninstall = (Get-ItemProperty $listed).UninstallString.Trim('"')
Start-And-Wait $uninstall "/VERYSILENT", "/SUPPRESSMSGBOXES" | Out-Null
Wait-Until "nothing of the program is left" 30 { -not (Test-Path (Split-Path $app)) }
Confirm-That "no copy runs" ((Get-Copies).Count -eq 0)
Confirm-That "it is out of the Start menu" (-not (Test-Path $shortcut))
Confirm-That "it is out of the list of apps" (-not (Test-Path $listed))
Confirm-That "it does not start at sign-in" (-not (Get-ItemProperty $run).N4TSULINK)
Confirm-That "the settings stay" ((Get-Content "$settings\secret") -eq $secret)

# The same by hand, page by page. Someone who turned the start at sign-in off in Windows keeps it off.
Set-ItemProperty $run N4TSULINK "`"$old`" start"
if (-not (Test-Path $choices)) { New-Item $choices -Force | Out-Null }
Set-ItemProperty $choices N4TSULINK ([byte[]](3, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8)) -Type Binary
$wizard = Start-Process $Setup -PassThru
Start-Sleep 5
Save-Screen 1
[System.Windows.Forms.SendKeys]::SendWait("{ENTER}")
Start-Sleep 2
Save-Screen 2
[System.Windows.Forms.SendKeys]::SendWait("{ENTER}")
Wait-Until "the wizard installs it" 60 { Test-Path $listed }
Start-Sleep 4
Save-Screen 3
[System.Windows.Forms.SendKeys]::SendWait("{ENTER}")
Wait-Until "the last page opens the window" 60 { Test-Window $app }
Confirm-That "the wizard has closed" $wizard.WaitForExit(10000)
Confirm-That "the start at sign-in stays off" ((Get-ItemProperty $choices).N4TSULINK[0] -eq 3)
Start-And-Wait $uninstall "/VERYSILENT", "/SUPPRESSMSGBOXES" | Out-Null
Wait-Until "it can be removed while its window is open" 30 { -not (Test-Path $app) }
