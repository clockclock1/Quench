# Opt-in real Inno smoke test using a unique AppId and synthetic binaries.
# Requires ISCC.exe and rustc. No live Quench installation or data is touched.
param([Parameter(Mandatory=$true)][string]$Iscc)
$ErrorActionPreference = 'Stop'
$root = Join-Path ([IO.Path]::GetTempPath()) ("Quench.Update.Fixture-" + [Guid]::NewGuid().ToString('N'))
$app = Join-Path $root 'installed'
$id = [Guid]::NewGuid().ToString().ToUpperInvariant()
$eventName = 'Local\Quench.Update.Ready.fixture-' + [Guid]::NewGuid().ToString('N')
$processes = [System.Collections.Generic.List[System.Diagnostics.Process]]::new()
New-Item -ItemType Directory -Path $root,$app | Out-Null
function Start-Fixture([string]$Path,[string[]]$Arguments) {
    if ($Arguments.Count) {
        $p = Start-Process -FilePath $Path -ArgumentList $Arguments -WorkingDirectory $root -WindowStyle Hidden -PassThru
    } else {
        $p = Start-Process -FilePath $Path -WorkingDirectory $root -WindowStyle Hidden -PassThru
    }
    $processes.Add($p)
    return $p
}
function Assert-Exit($p,[int]$timeout) {
    if (-not $p.WaitForExit($timeout) -or $p.ExitCode -ne 0) { throw 'Fixture process failed' }
}
try {
    $source = 'fn main() { let exe=std::env::current_exe().unwrap(); let d=exe.parent().unwrap(); let v=if cfg!(old) {"old"}else{"new"}; let cli=exe.file_name().unwrap()=="quench.exe"; use std::io::Write; if !cli {writeln!(std::fs::OpenOptions::new().create(true).append(true).open(d.join("starts.txt")).unwrap(), "{v}").unwrap();} if v=="old" { while !d.join(if cli {"stop-cli"} else {"stop"}).exists(){std::thread::sleep(std::time::Duration::from_millis(50));} } }'
    $rs=Join-Path $root 'fixture.rs'
    Set-Content -LiteralPath $rs -Value $source -Encoding utf8
    $template=[IO.File]::ReadAllText((Join-Path $PSScriptRoot 'quench.iss'))
    $template=$template.Replace('9F4C6E2B-7B4D-4F0D-9B2E-4A8D3A21E701',$id)
    $template=$template.Replace('AppName=Quench',"AppName=Quench Update Fixture $id")
    $template=$template.Replace('DefaultGroupName=Quench',"DefaultGroupName=Quench Update Fixture $id")
    $template=$template.Replace('DefaultDirName={autopf}\Quench',"DefaultDirName=$app")
    # Even if a caller omits /TASKS, the fixture never edits PATH.
    $template=$template.Replace("Name: `"addtopath`"; Description: `"{cm:AddToPath}`"","Name: `"addtopath`"; Description: `"{cm:AddToPath}`"; Flags: unchecked")
    $iss=Join-Path $root 'quench.iss'
    Set-Content -LiteralPath $iss -Value $template -Encoding utf8
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'lang') -Destination $root -Recurse
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'quench.ico') -Destination $root
    foreach($version in @('1.0.0','2.0.0')) {
        $stage=Join-Path $root $version
        New-Item -ItemType Directory -Path $stage | Out-Null
        $argsRust=@('--edition=2024','--crate-name','quench_update_fixture','-o',(Join-Path $stage 'quench-ui.exe'),$rs)
        if($version -eq '1.0.0') {$argsRust+=@('--cfg','old')}
        & rustc @argsRust
        if($LASTEXITCODE -ne 0){throw 'Synthetic binary compilation failed'}
        Copy-Item -LiteralPath (Join-Path $stage 'quench-ui.exe') -Destination (Join-Path $stage 'quench.exe')
        foreach($name in @('README.md','README.zh-CN.md','CHANGELOG.md','LICENSE','THIRD_PARTY_NOTICES.txt')){
            Set-Content -LiteralPath (Join-Path $stage $name) -Value "fixture $version"
        }
        & $Iscc "/DMyAppVersion=$version" "/DMyAppTag=v$version" "/DMyStageDir=$stage" "/DMyOutputDir=$root" $iss
        if($LASTEXITCODE -ne 0){throw "Inno compilation failed: $version"}
    }
    $setup1=Join-Path $root 'quench-v1.0.0-windows-x86_64-setup.exe'
    $setup2=Join-Path $root 'quench-v2.0.0-windows-x86_64-setup.exe'
    $common=@('/VERYSILENT','/NORESTART','/SUPPRESSMSGBOXES','/NOCLOSEAPPLICATIONS','/NORESTARTAPPLICATIONS','/CURRENTUSER','/NOICONS','/TASKS=""',('/DIR="{0}"' -f $app))
    Assert-Exit (Start-Fixture $setup1 $common) 120000
    $exe=Join-Path $app 'quench-ui.exe'
    $payload = @('quench-ui.exe','quench.exe','README.md','README.zh-CN.md','CHANGELOG.md','LICENSE','THIRD_PARTY_NOTICES.txt')
    function Assert-Payload([string]$version) {
        foreach ($name in $payload) {
            $expected = (Get-FileHash -LiteralPath (Join-Path (Join-Path $root $version) $name)).Hash
            if ((Get-FileHash -LiteralPath (Join-Path $app $name)).Hash -ne $expected) {
                throw "Unexpected contents: $name (expected fixture $version)"
            }
        }
    }
    Assert-Payload '1.0.0'
    $user=Join-Path $app 'synthetic-user-data.txt'
    Set-Content -LiteralPath $user -Value 'keep me'
    # Deliberately hold the old CLI mapped. Setup should leave every old byte
    # untouched and reopen the old desktop after its own graceful exit.
    $faultEvent=$eventName+'.Fault'
    $faultReady=[Threading.EventWaitHandle]::new($false,[Threading.EventResetMode]::ManualReset,$faultEvent)
    $faultCommit=[Threading.EventWaitHandle]::new($false,[Threading.EventResetMode]::ManualReset,"$faultEvent.Commit")
    $old=Start-Fixture $exe @()
    # Simulate an incomplete installation using only our own fixture. There
    # must be no READY, replacement, or request to close the old process.
    $missing = Join-Path $app 'README.md'
    Remove-Item -LiteralPath $missing
    try {
        $broken=Start-Fixture $setup2 ($common+@("/QUENCHWAITPID=$($old.Id)","/QUENCHREADY=$faultEvent",('/QUENCHTARGET="{0}"' -f $app)))
        if (-not $broken.WaitForExit(30000) -or $broken.ExitCode -eq 0 -or $faultReady.WaitOne(0) -or $old.HasExited) {
            throw 'Incomplete installation was not refused before readiness'
        }
        if (Test-Path -LiteralPath $missing) { throw 'Incomplete target was unexpectedly modified' }
        Write-Output 'Verified incomplete install refused before READY; old desktop stayed open.'
    } finally {
        Copy-Item -LiteralPath (Join-Path $root '1.0.0\README.md') -Destination $missing
    }
    # A current client may abandon an armed Setup without waiting 45s for its
    # commit lease to expire. Keep the old desktop alive throughout, and prove
    # a subsequent updater can acquire the same fixture Setup mutex normally.
    $cancelEvent=$eventName+'.Cancelled'
    $cancelReady=[Threading.EventWaitHandle]::new($false,[Threading.EventResetMode]::ManualReset,$cancelEvent)
    $cancelCommit=[Threading.EventWaitHandle]::new($false,[Threading.EventResetMode]::ManualReset,"$cancelEvent.Commit")
    $cancelAbort=[Threading.EventWaitHandle]::new($false,[Threading.EventResetMode]::ManualReset,"$cancelEvent.Abort")
    try {
        $cancelled=Start-Fixture $setup2 ($common+@("/QUENCHWAITPID=$($old.Id)","/QUENCHREADY=$cancelEvent",('/QUENCHTARGET="{0}"' -f $app)))
        if(-not $cancelReady.WaitOne(30000)){throw 'Abandon fixture did not reach READY'}
        [void]$cancelAbort.Set()
        if(-not $cancelled.WaitForExit(15000) -or $cancelled.ExitCode -eq 0 -or $cancelCommit.WaitOne(0) -or $old.HasExited) {
            throw 'Abandoned handoff did not exit promptly without authorizing installation'
        }
        Assert-Payload '1.0.0'
        Write-Output 'Verified READY then ABORT: old desktop alive; installer terminated cooperatively; all original payload retained.'
    } finally {
        $cancelAbort.Dispose();$cancelCommit.Dispose();$cancelReady.Dispose()
    }
    $cli=Start-Fixture (Join-Path $app 'quench.exe') @()
    try {
        $fault=Start-Fixture $setup2 ($common+@("/QUENCHWAITPID=$($old.Id)","/QUENCHREADY=$faultEvent",('/QUENCHTARGET="{0}"' -f $app)))
        if(-not $faultReady.WaitOne(30000)){throw 'Failure fixture did not reach readiness'}
        [void]$faultCommit.Set()
        Set-Content -LiteralPath (Join-Path $app 'stop') -Value 'graceful shutdown'
        Assert-Exit $old 10000
        if(-not $fault.WaitForExit(120000) -or $fault.ExitCode -eq 0){throw 'Locked CLI update did not fail safely'}
        Assert-Payload '1.0.0'
        $starts=Join-Path $app 'starts.txt'
        $until=[DateTime]::UtcNow.AddSeconds(10)
        do{Start-Sleep -Milliseconds 200;$n=@(Get-Content -LiteralPath $starts | Where-Object {$_ -eq 'old'}).Count}until($n -ge 2 -or [DateTime]::UtcNow -ge $until)
        if($n -ne 2){throw 'Failed upgrade did not restore exactly one old desktop'}
        Write-Output 'Verified locked CLI: installer failed; all seven old files unchanged; old desktop restarted exactly once.'
    } finally {
        Set-Content -LiteralPath (Join-Path $app 'stop-cli') -Value 'graceful shutdown'
        Assert-Exit $cli 10000
        $faultReady.Dispose();$faultCommit.Dispose()
    }
    # Scope is this exact synthetic fixture directory.
    Remove-Item -LiteralPath (Join-Path $app 'stop')
    $old=Start-Fixture $exe @()
    $ready=[Threading.EventWaitHandle]::new($false,[Threading.EventResetMode]::ManualReset,$eventName)
    $commit=[Threading.EventWaitHandle]::new($false,[Threading.EventResetMode]::ManualReset,"$eventName.Commit")
    try {
        $argsUpdate=$common+@("/QUENCHWAITPID=$($old.Id)","/QUENCHREADY=$eventName",('/QUENCHTARGET="{0}"' -f $app))
        $update=Start-Fixture $setup2 $argsUpdate
        if(-not $ready.WaitOne(30000)){throw 'Installer did not confirm readiness'}
        if($old.HasExited){throw 'Old desktop exited before commit'}
        Assert-Payload '1.0.0'
        [void]$commit.Set()
        Set-Content -LiteralPath (Join-Path $app 'stop') -Value 'graceful shutdown'
        Assert-Exit $old 10000
        Assert-Exit $update 120000
        Assert-Payload '2.0.0'
        $starts=Join-Path $app 'starts.txt'
        $until=[DateTime]::UtcNow.AddSeconds(10)
        do{Start-Sleep -Milliseconds 200;$lines=@(Get-Content -LiteralPath $starts)}until(($lines -contains 'new') -or [DateTime]::UtcNow -ge $until)
        Start-Sleep -Seconds 1
        if(@(Get-Content -LiteralPath $starts | Where-Object {$_ -eq 'new'}).Count -ne 1){throw 'New app was not launched exactly once'}
        if((Get-Content -LiteralPath $user).Trim() -ne 'keep me'){throw 'Fixture data changed'}
        Write-Output 'Verified real silent Setup: old live during readiness; commit; graceful exit; new bytes; one restart; preserved data.'
    } finally {$ready.Dispose();$commit.Dispose()}
} finally {
    foreach($p in $processes){
        if(-not $p.HasExited -and $p.Path.StartsWith($root+'\',[StringComparison]::OrdinalIgnoreCase)){
            $p.Kill();$p.WaitForExit()
        }
    }
    $uninstaller=Join-Path $app 'unins000.exe'
    if(Test-Path -LiteralPath $uninstaller){
        $un=Start-Process -FilePath $uninstaller -ArgumentList '/VERYSILENT','/NORESTART','/SUPPRESSMSGBOXES' -WindowStyle Hidden -Wait -PassThru
        if($un.ExitCode -ne 0){Write-Warning 'Isolated fixture uninstall failed'}
    }
    # Retained for troubleshooting; contains only synthetic fixture files.
    Write-Output "Fixture artifacts: $root"
}
