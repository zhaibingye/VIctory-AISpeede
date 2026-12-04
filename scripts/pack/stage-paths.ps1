# Vendor dependencies stay out of source worktrees and are never followed through links.
function Assert-NotLink([string]$Path) {
    $item = Get-Item -LiteralPath $Path -Force -ErrorAction Ignore
    if ($item -and ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw "Reparse point: $Path" }
}
function Get-IsolatedPath([string]$Path) {
    if ($Path -notmatch '^[a-z]:[\\/]' -or $Path.Substring(2) -match '[:*?"<>|]') { throw "Expected absolute local path: $Path" }
    $full = [IO.Path]::TrimEndingDirectorySeparator([IO.Path]::GetFullPath($Path))
    if ($full -eq [IO.Path]::GetPathRoot($full) -or $full -match '(?:[. ](?:\\|$)|(?:^|\\)\.git(?:\\|$))') { throw "Invalid folder: $Path" }
    if ([IO.DriveInfo]::new($full.Substring(0, 3)).DriveType -eq 'Network') { throw "Not a local drive: $Path" }
    for ($dir = [IO.DirectoryInfo]::new($full); $dir; $dir = $dir.Parent) {
        Assert-NotLink $dir.FullName
        # The ignored dependency tree can contain both build outputs and worktrees.
        $project = Test-Path -LiteralPath (Join-Path $dir.FullName '.victory-root') -PathType Leaf
        if ($project -or (Test-Path -LiteralPath (Join-Path $dir.FullName '.git'))) {
            $deps = (Join-Path $dir.FullName '依赖') + '\'
            if (-not $project -or -not $full.StartsWith($deps, [StringComparison]::OrdinalIgnoreCase)) { throw "Inside source tree: $Path" }
        }
    }
    return $full
}
function Assert-DisjointPaths([string]$Cache, [string]$Destination) {
    foreach ($pair in @(@($Cache, $Destination), @($Destination, $Cache))) {
        if (($pair[0] + '\').StartsWith(($pair[1] + '\'), [StringComparison]::OrdinalIgnoreCase)) {
            throw 'Cache and destination must be disjoint.'
        }
    }
}
