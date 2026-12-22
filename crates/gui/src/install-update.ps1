# Embedded in trackcut.exe. No remote text is evaluated as a command.
$ErrorActionPreference = 'Stop'
$env:PSModulePath = "$PSHOME\Modules"
$app = $env:TC_DIR
$file = $env:TC_PACKAGE
$exe = Join-Path $app 'trackcut.exe'
$work = $null
$keepBackup = $false
try {
    $parent = Get-Process -Id ([int]$env:TC_PARENT) -ErrorAction SilentlyContinue
    if ($parent -and !$parent.WaitForExit(60000)) { throw 'TrackCut is still running.' }
    $stream = [IO.File]::OpenRead($file)
    $sha = [Security.Cryptography.SHA256]::Create()
    try { $digest = [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-','') }
    finally { $sha.Dispose() }
    if ($digest -ne $env:TC_SHA256) {
        throw 'SHA-256 mismatch.'
    }
    if ($file.EndsWith('-setup.exe')) {
        $argsList = '/SILENT /CURRENTUSER /NORESTART /SP- /DIR="' + $app + '"'
        $setup = Start-Process -FilePath $file -ArgumentList $argsList -Wait -PassThru
        if ($setup.ExitCode -ne 0) { throw "Setup failed ($($setup.ExitCode))." }
    } else {
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        $prefix = [IO.Path]::GetFileName($file) -replace '-portable\.zip$', ''
        $work = Join-Path $app ('.trackcut-' + [guid]::NewGuid().ToString('N'))
        $incoming = Join-Path $work 'incoming'
        $backup = Join-Path $work 'backup'
        [IO.Directory]::CreateDirectory($incoming) | Out-Null
        [IO.Directory]::CreateDirectory($backup) | Out-Null
        $zip = [IO.Compression.ZipFile]::OpenRead($file)
        $files = @()
        try {
            foreach ($entry in $zip.Entries) {
                if (!$entry.Name) { continue }
                if (!$entry.FullName.StartsWith($prefix + '/')) { throw 'Unexpected ZIP layout.' }
                $rel = $entry.FullName.Substring($prefix.Length+1)
                if ($rel -in 'ui.ini','portable.ini','portable.txt') { continue }
                if ($rel -notmatch '^(trackcut(-cli)?\.exe|edition\.txt|README\.md|THIRD-PARTY-NOTICES\.txt|LICENSE-(MIT|APACHE)|(tools|licenses)/.+)$') {
                    throw "Unexpected file: $rel"
                }
                $dest = $app
                foreach ($part in $rel.Split('/')) {
                    if ($part -notmatch '^[a-zA-Z0-9_+.-]+$' -or $part.EndsWith('.')) { throw 'Invalid path.' }
                    $dest = Join-Path $dest $part
                    if ((Test-Path -LiteralPath $dest) -and
                        (([IO.File]::GetAttributes($dest) -band [IO.FileAttributes]::ReparsePoint) -ne 0)) {
                        throw "Linked path: $rel"
                    }
                }
                $source = Join-Path $incoming $rel
                [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($source)) | Out-Null
                [IO.Compression.ZipFileExtensions]::ExtractToFile($entry,$source)
                $files += $rel
            }
        } finally { $zip.Dispose() }
        foreach ($required in 'trackcut.exe','trackcut-cli.exe','tools/ffmpeg/bin/ffmpeg.exe','tools/ffmpeg/bin/ffprobe.exe','tools/mkvtoolnix/mkvmerge.exe','tools/mkvtoolnix/mkvextract.exe') {
            if ($required -notin $files) { throw "Missing $required" }
        }
        $changed = New-Object System.Collections.Stack
        try {
            foreach ($rel in $files) {
                $dest = Join-Path $app $rel
                $old = Join-Path $backup $rel
                $new = Join-Path $incoming $rel
                [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($dest)) | Out-Null
                if ([IO.File]::Exists($dest)) {
                    [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($old)) | Out-Null
                    [IO.File]::Move($dest,$old)
                }
                $changed.Push($rel)
                [IO.File]::Move($new,$dest)
            }
        } catch {
            $keepBackup = $true
            while ($changed.Count) {
                $rel = $changed.Pop()
                $dest = Join-Path $app $rel
                $old = Join-Path $backup $rel
                if (![IO.File]::Exists((Join-Path $incoming $rel))) { [IO.File]::Delete($dest) }
                if ([IO.File]::Exists($old)) { [IO.File]::Move($old,$dest) }
            }
            $keepBackup = $false
            throw
        }
    }
    Start-Process -FilePath $exe -WorkingDirectory $app
} catch {
    $reason = $_.Exception.Message
    if ($keepBackup) { $reason += " Backup: $backup" }
    Add-Type -AssemblyName System.Windows.Forms
    [Windows.Forms.MessageBox]::Show($reason,'TrackCut update') | Out-Null
    exit 1
} finally {
    if ($work -and !$keepBackup -and [IO.Directory]::Exists($work)) { [IO.Directory]::Delete($work,$true) }
    if ($stream) { $stream.Dispose() }
    [IO.File]::Delete($file)
    [IO.Directory]::Delete([IO.Path]::GetDirectoryName($file),$false)
}
