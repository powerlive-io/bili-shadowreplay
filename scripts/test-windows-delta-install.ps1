# powershell.exe -NoProfile -File scripts/test-windows-delta-install.ps1
# Exercise real filesystem transactions without modifying HKCU or launching an app.
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/windows-delta-install.ps1"

function Start-DeltaApp($Exe) {
    $value = [IO.File]::ReadAllText($Exe)
    if ($case -eq 'launch-error' -and $value -eq 'new') { throw 'Cannot launch' }
    if ($case -eq 'rollback-error' -and $value -eq 'new') {
        [IO.File]::WriteAllText($files[0].New, 'block undo')
        throw 'Cannot launch'
    }
    $script:launched += $value
}

$cases = @('success', 'missing-file', 'registry-error', 'launch-error', 'rollback-error', 'uninstaller')
if ($env:OS -eq 'Windows_NT') { $cases += 'locked-dll' }
foreach ($case in $cases) {
    $dir = [IO.Path]::Combine([IO.Path]::GetTempPath(), [IO.Path]::GetRandomFileName())
    $root = [IO.Path]::Combine($dir, 'App [1] & $test''s')
    $stage = [IO.Path]::Combine($dir, 'staging')
    $new = [IO.Path]::Combine($stage, 'new')
    $backup = [IO.Path]::Combine($stage, 'backup')
    $exe = [IO.Path]::Combine($root, 'bili-shadowreplay.exe')
    $dll = [IO.Path]::Combine('runtime', 'lib.dll')
    $script:launched = ''
    $key = [pscustomobject]@{ DisplayVersion = 'old' }
    $key | Add-Member ScriptMethod GetValue { param($name) $this.$name }
    $key | Add-Member ScriptMethod SetValue {
        param($name, $value)
        if ($case -eq 'registry-error') { throw 'Cannot write registry' }
        $this.$name = $value
    }
    try {
        foreach ($path in $root, $new) {
            [void][IO.Directory]::CreateDirectory([IO.Path]::Combine($path, 'runtime'))
            $value = if ($path -eq $root) { 'old' } else { 'new' }
            [IO.File]::WriteAllText([IO.Path]::Combine($path, 'bili-shadowreplay.exe'), $value)
            [IO.File]::WriteAllText([IO.Path]::Combine($path, $dll), $value)
        }
        $extras = @('uninstall.exe', [IO.Path]::Combine('runtime', 'user.txt'))
        foreach ($extra in $extras) {
            [IO.File]::WriteAllText([IO.Path]::Combine($root, $extra), 'keep')
        }
        if ($case -eq 'uninstaller') {
            [IO.File]::WriteAllText([IO.Path]::Combine($new, 'uninstall.exe'), 'bad')
            try { $null = Get-DeltaFiles $new $root $backup; throw 'Accepted uninstaller' }
            catch { if ($_.Exception.Message -notlike 'Unexpected NSIS file*') { throw } }
            continue
        }

        $files = @(Get-DeltaFiles $new $root $backup | Sort-Object { $_.Live -ne $exe })
        if ($case -eq 'missing-file') { [IO.File]::Delete($files[0].New) }
        if ($case -eq 'locked-dll') {
            $lock = [IO.File]::Open([IO.Path]::Combine($root, $dll), 'Open', 'Read', 'None')
        }
        $failed = $false
        try { Install-DeltaFiles $files $key old new $exe $stage }
        catch { $failed = $true; if ($case -eq 'success') { throw } }
        finally { if ($case -eq 'locked-dll') { $lock.Dispose() } }
        if ($case -eq 'rollback-error') {
            if (!$failed -or $script:launched -or [IO.File]::ReadAllText($files[0].Saved) -ne 'old') {
                throw 'Incomplete rollback must retain backups and skip launch'
            }
            continue
        }
        $expected = if ($case -eq 'success') { 'new' } else { 'old' }
        if ($failed -ne ($case -ne 'success') -or $script:launched -ne $expected -or
            $key.DisplayVersion -ne $expected -or [IO.Directory]::Exists($stage) -or
            [IO.File]::ReadAllText($exe) -ne $expected -or
            [IO.File]::ReadAllText([IO.Path]::Combine($root, $dll)) -ne $expected) {
            throw "Unexpected transaction outcome: $case"
        }
        foreach ($extra in $extras) {
            if ([IO.File]::ReadAllText([IO.Path]::Combine($root, $extra)) -ne 'keep') {
                throw "Modified unrelated file: $extra"
            }
        }
    } finally {
        [IO.Directory]::Delete($dir, $true)
    }
}
Write-Host 'Windows delta transaction tests passed'
