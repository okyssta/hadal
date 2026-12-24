# Publish a release: tag origin/main with the version in its Cargo.toml.
# The pushed tag starts .github/workflows/release.yml, which builds and uploads
# the binaries that `hadal update` downloads.
$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')

git fetch --quiet --tags origin main
if ($LASTEXITCODE) { throw 'git fetch failed' }
$found = git show origin/main:Cargo.toml | Select-String '^version = "(.+)"' | Select-Object -First 1
$tag = 'v' + $found.Matches[0].Groups[1].Value
if (git tag --list $tag) { throw "$tag already exists: raise the version in Cargo.toml first" }

git tag $tag origin/main
if ($LASTEXITCODE) { throw 'git tag failed' }
git push origin $tag
if ($LASTEXITCODE) { git tag --delete $tag; throw 'git push failed' }
Write-Host "pushed $tag: the release appears once the workflow finishes"
