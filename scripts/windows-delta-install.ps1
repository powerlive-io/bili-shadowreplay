# Embedded in delta/windows.rs; never run a script from the patch or staging tree.
# Keep compatible with Windows PowerShell 5.1.

function Assert-DeltaPath($Path, $Directory) {
    $attributes = [IO.File]::GetAttributes($Path)
    if (($attributes -band [IO.FileAttributes]::ReparsePoint) -or
        $attributes.HasFlag([IO.FileAttributes]::Directory) -ne $Directory) {
        throw "Unexpected file type: $Path"
    }
}

function Open-DeltaRegistration($Root, $Product, $Current) {
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = [Security.Principal.WindowsPrincipal]::new($identity)
    if ($principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw 'Elevated updates require the full installer'
    }
    Assert-DeltaPath $Root $true
    Assert-DeltaPath "$Root\bili-shadowreplay.exe" $false
    Assert-DeltaPath "$Root\uninstall.exe" $false

    # Tauri's currentUser NSIS template stores both paths including the quotes.
    $path = "Software\Microsoft\Windows\CurrentVersion\Uninstall\$Product"
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($path, $true)
    if (!$key -or $key.GetValue('WindowsInstaller') -or
        $key.GetValue('MainBinaryName') -ne 'bili-shadowreplay.exe' -or
        $key.GetValue('InstallLocation') -ne ('"' + $Root + '"') -or
        $key.GetValue('UninstallString') -ne ('"' + $Root + '\uninstall.exe"') -or
        $key.GetValue('DisplayVersion') -cne $Current) {
        throw 'Not the expected current-user NSIS installation'
    }
    return $key
}

function Get-DeltaFiles($New, $Root, $Backup) {
    # The parent verified equal managed file sets. Walk only the verified output,
    # never remove/rename the install directory or enumerate unrelated user data.
    Assert-DeltaPath $New $true
    Assert-DeltaPath $Root $true
    [void][IO.Directory]::CreateDirectory($Backup)
    Assert-DeltaPath $Backup $true
    foreach ($item in [IO.DirectoryInfo]::new($New).GetFileSystemInfos()) {
        if ($item.Name -in 'uninstall.exe', '$PLUGINSDIR') {
            throw 'Unexpected NSIS file in delta'
        }
        $live = [IO.Path]::Combine($Root, $item.Name)
        $saved = [IO.Path]::Combine($Backup, $item.Name)
        if ($item -is [IO.DirectoryInfo]) {
            Get-DeltaFiles $item.FullName $live $saved
        } else {
            Assert-DeltaPath $item.FullName $false
            Assert-DeltaPath $live $false
            [pscustomobject]@{ New = $item.FullName; Live = $live; Saved = $saved }
        }
    }
}

function Start-DeltaApp($Exe) {
    $start = [Diagnostics.ProcessStartInfo]::new($Exe)
    $start.WorkingDirectory = [IO.Path]::GetDirectoryName($Exe)
    $start.UseShellExecute = $false
    foreach ($name in 'ROOT', 'CURRENT', 'PRODUCT', 'PID', 'NEW', 'VERSION') {
        $start.EnvironmentVariables.Remove("BSR_DELTA_$name")
    }
    [void][Diagnostics.Process]::Start($start)
}

function Install-DeltaFiles($Files, $Key, $Current, $Version, $Exe, $Staging) {
    $clean = $false
    $versionChanged = $false
    $undo = [Collections.Generic.Stack[object]]::new()
    try {
        if ($Key.GetValue('DisplayVersion') -cne $Current) {
            throw 'Installation changed while waiting for exit'
        }
        # Move the executable out first and put it back last. Same-volume,
        # no-overwrite renames let us reverse every completed move on failure.
        foreach ($file in $Files) {
            [IO.File]::Move($file.Live, $file.Saved)
            $undo.Push(@($file.Saved, $file.Live))
        }
        for ($i = $Files.Count - 1; $i -ge 0; --$i) {
            $file = $Files[$i]
            [IO.File]::Move($file.New, $file.Live)
            $undo.Push(@($file.Live, $file.New))
        }
        $Key.SetValue('DisplayVersion', $Version)
        $versionChanged = $true
        Start-DeltaApp $Exe
        $clean = $true
    } catch {
        # Restore as much as possible even if a lock prevents one rename.
        # Never erase the only backup or run a mixed tree on incomplete rollback.
        $restored = $true
        while ($undo.Count) {
            $move = $undo.Pop()
            try { [IO.File]::Move($move[0], $move[1]) } catch { $restored = $false }
        }
        if ($versionChanged) {
            try { $Key.SetValue('DisplayVersion', $Current) } catch { $restored = $false }
        }
        $clean = $restored
        if ($clean) { Start-DeltaApp $Exe }
        throw
    } finally {
        if ($clean) { [IO.Directory]::Delete($Staging, $true) }
    }
}

function Invoke-DeltaInstall {
    $ErrorActionPreference = 'Stop'
    $root = $env:BSR_DELTA_ROOT
    $current = $env:BSR_DELTA_CURRENT
    $key = Open-DeltaRegistration $root $env:BSR_DELTA_PRODUCT $current
    $new = $env:BSR_DELTA_NEW
    if (!$new) { return } # Eligibility check only.

    $staging = [IO.Path]::GetDirectoryName($new)
    Assert-DeltaPath $staging $true
    $backup = [IO.Path]::Combine($staging, [IO.Path]::GetRandomFileName())
    $exe = [IO.Path]::Combine($root, 'bili-shadowreplay.exe')
    $files = @(Get-DeltaFiles $new $root $backup | Sort-Object { $_.Live -ne $exe })
    if (!$files.Count -or $files[0].Live -ne $exe) { throw 'Missing staged executable' }

    # Open the process handle before acknowledging so PID reuse is irrelevant.
    $app = [Diagnostics.Process]::GetProcessById([int]$env:BSR_DELTA_PID)
    [void]$app.Handle
    [Console]::OpenStandardOutput().WriteByte(1)
    if ([Console]::OpenStandardInput().ReadByte() -ne 1) { return }
    if (!$app.WaitForExit(120000)) {
        [IO.Directory]::Delete($staging, $true)
        return
    }
    Install-DeltaFiles $files $key $current $env:BSR_DELTA_VERSION $exe $staging
}
