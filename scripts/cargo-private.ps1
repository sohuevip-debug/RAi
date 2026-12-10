param(
    [Parameter(ValueFromRemainingArguments = $true)]
    [string[]] $CargoArgs
)

if ([string]::IsNullOrWhiteSpace($env:saicad)) {
    throw "Missing environment variable 'saicad'. Set it to a GitHub PAT with read access to the private dependency repositories."
}

# Inject credentials only into this process tree. Nothing is written to Git config.
$previousCount = $env:GIT_CONFIG_COUNT
$previousKey0 = $env:GIT_CONFIG_KEY_0
$previousValue0 = $env:GIT_CONFIG_VALUE_0

try {
    $env:GIT_CONFIG_COUNT = "1"
    $env:GIT_CONFIG_KEY_0 = "url.https://x-access-token:$($env:saicad)@github.com/.insteadOf"
    $env:GIT_CONFIG_VALUE_0 = "https://github.com/"

    & cargo @CargoArgs
    exit $LASTEXITCODE
}
finally {
    $env:GIT_CONFIG_COUNT = $previousCount
    $env:GIT_CONFIG_KEY_0 = $previousKey0
    $env:GIT_CONFIG_VALUE_0 = $previousValue0
}
