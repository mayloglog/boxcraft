# Local Hyper-V only. Environment variables carry data, never PowerShell code.
# Emit UTF-8 so localized error messages from Windows cmdlets survive redirection.
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
$OutputEncoding = [Console]::OutputEncoding
$ErrorActionPreference = 'Stop'
# The desktop matches "Hyper-V is not enabled" to offer its setup steps.
if (-not (Get-Module -ListAvailable Hyper-V)) { throw 'Hyper-V is not enabled. Turn on the Hyper-V Windows feature, then restart.' }
Import-Module Hyper-V -ErrorAction Stop
try { $null = Get-VMHost -ErrorAction Stop } catch {
    # A standard (non-elevated) session needs group membership. The desktop matches this text.
    if ("$_" -match 'required permission') { throw 'Hyper-V needs permission for this account. Add it to the Hyper-V Administrators group, then sign out and back in.' }
    throw
}
if ((Get-Service vmms).Status -ne 'Running') { throw 'Start the Hyper-V management service.' }
if ($env:BOXCRAFT_ACTION -eq 'probe') { return }
if ($env:BOXCRAFT_ACTION -notin 'check','live','console') { throw 'Unknown BoxCraft operation.' }

# A temporary VM has no saved boot entries, so its firmware starts only \EFI\BOOT\BOOTX64.EFI. Debian and
# others install their loader under \EFI\<name> alone. Copy that one loader folder to the fallback path.
function Add-FallbackLoader($path) {
    foreach ($write in $false, $true) {
        $mounted = Mount-VHD -Path $path -NoDriveLetter -ReadOnly:(-not $write) -Passthru
        try {
            $esp = $mounted | Get-Disk | Get-Partition | Where-Object GptType -eq '{c12a7328-f81f-11d2-ba4b-00a0c93ec93b}' | Select-Object -First 1
            $efi = if ($esp) { ($esp | Get-Volume).Path + 'EFI' }
            if (-not $efi -or -not (Test-Path -LiteralPath $efi) -or (Test-Path -LiteralPath "$efi\BOOT\BOOTX64.EFI")) { return }
            $found = @(foreach ($folder in Get-ChildItem -LiteralPath $efi -Directory) {
                'shimx64.efi', 'grubx64.efi', 'systemd-bootx64.efi' | ForEach-Object { Join-Path $folder.FullName $_ } |
                    Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
            })
            # Two installed systems would need a choice. Leave such a disk as it is.
            if ($found.Count -ne 1) { return }
            if ($write) {
                $null = New-Item -ItemType Directory -Force -Path "$efi\BOOT"
                # shim's fallback program would re-register the entry and restart the guest on every boot.
                Get-ChildItem -LiteralPath (Split-Path $found[0]) -File | Where-Object Name -notmatch '^fb|\.csv$' |
                    Copy-Item -Destination "$efi\BOOT"
                Copy-Item -LiteralPath $found[0] -Destination "$efi\BOOT\BOOTX64.EFI"
            }
        } finally { Dismount-VHD -Path $path }
    }
}

$name = 'BoxCraft-' + [guid]::NewGuid().ToString('N')
$machine = $null
try {
    $live = $env:BOXCRAFT_ACTION -ne 'check'
    $bytes = if ($live) { [int64]$env:BOXCRAFT_MIB * 1MB } else { 512MB }
    $legacy = $live -and $env:BOXCRAFT_FIRMWARE -eq 'BIOS'
    $generation = if ($legacy) { 1 } else { 2 }
    $disk = if ($live) { $env:BOXCRAFT_DISK }
    if ($disk) {
        # Attach only the plain dynamic disk BoxCraft created, at its recorded capacity. Remove-VM keeps it.
        $vhd = Get-VHD -Path $disk
        if ($vhd.Attached) { throw 'This disk is already in use.' }
        if ($vhd.VhdFormat -ne 'VHDX' -or $vhd.VhdType -ne 'Dynamic' -or $vhd.ParentPath -or $vhd.Size -ne [int64]$env:BOXCRAFT_GIB * 1GB) {
            throw 'This disk is not the one BoxCraft created for this machine.'
        }
        if (-not $legacy -and -not $env:BOXCRAFT_ISO) { Add-FallbackLoader $disk }
    }
    $nat = $disk -and $env:BOXCRAFT_NAT -eq '1'
    if ($nat) {
        # NAT uses the switch Windows provides, found by its fixed ID. BoxCraft never creates or changes a switch.
        $uplink = Get-VMSwitch -Id 'c08cb7b8-9b3c-408e-8e30-5e16a3aeb444' -ErrorAction SilentlyContinue
        if (-not $uplink) { throw 'NAT needs the Hyper-V Default Switch, which this computer does not have. Set the network of this machine to Disconnected.' }
        if ($env:BOXCRAFT_MAC -notmatch '^525400[0-9a-f]{6}$') { throw 'Invalid network adapter address.' }
    }
    $machine = New-VM -Name $name -Generation $generation -NoVHD -MemoryStartupBytes $bytes
    if (-not $live) { return }
    Set-VM -VM $machine -AutomaticStartAction Nothing -AutomaticStopAction TurnOff -AutomaticCheckpointsEnabled $false -CheckpointType Disabled
    $machine | Get-VMNetworkAdapter | Remove-VMNetworkAdapter
    # The 32-bit profile gets the emulated DEC 21140 adapter, which old systems have a driver for.
    $nic = if ($nat) { Add-VMNetworkAdapter -VM $machine -IsLegacy ($legacy -and $env:BOXCRAFT_NIC -eq 'legacy') -SwitchName $uplink.Name -StaticMacAddress $env:BOXCRAFT_MAC -Passthru }
    Set-VMProcessor -VM $machine -Count ([int]$env:BOXCRAFT_CPUS)
    if ($legacy) {
        if ($disk) { Add-VMHardDiskDrive -VM $machine -ControllerType IDE -Path $disk }
        $dvd = Get-VMDvdDrive -VM $machine | Select-Object -First 1
        if (-not $env:BOXCRAFT_ISO) { }
        elseif ($dvd) { Set-VMDvdDrive -VMDvdDrive $dvd -Path $env:BOXCRAFT_ISO }
        else { Add-VMDvdDrive -VM $machine -Path $env:BOXCRAFT_ISO }
        Set-VMBios -VM $machine -StartupOrder @('CD','IDE','LegacyNetworkAdapter','Floppy')
    } else {
        # A temporary VM has fresh firmware variables, so a disk boots through its fallback loader (Add-FallbackLoader).
        $boot = if ($disk) { Add-VMHardDiskDrive -VM $machine -Path $disk -Passthru }
        if ($env:BOXCRAFT_ISO) { $boot = Add-VMDvdDrive -VM $machine -Path $env:BOXCRAFT_ISO -Passthru }
        Set-VMFirmware -VM $machine -FirstBootDevice $boot -EnableSecureBoot Off
    }
    # A GPU partition and a bridged adapter are added by BoxCraft itself through WMI, not by this script, while the VM is still off.
    if ($env:BOXCRAFT_HANDOFF -eq '1') {
        [Console]::Out.WriteLine('V ' + $machine.Id.Guid.ToUpper())
        if ([Console]::In.ReadLine() -ne 'go') { throw 'BoxCraft did not finish preparing the VM.' }
    }
    Start-VM -VM $machine | Out-Null
    if ($env:BOXCRAFT_ACTION -eq 'live') {
        $console = Start-Process -FilePath "$env:SystemRoot\System32\vmconnect.exe" -ArgumentList @('localhost',$name) -PassThru
        while (-not $console.WaitForExit(1000)) {
            if ((Get-VM -Id $machine.Id).State -eq 'Off') { break }
        }
        return
    }
    # BoxCraft draws this console itself. Frames go to stdout as "F width height bytes" plus
    # RGB565 data. Commands arrive as lines on stdin. End of input ends the session.
    $ns = 'root\virtualization\v2'
    $guid = $machine.Id.Guid.ToUpper()
    $system = Get-CimInstance -Namespace $ns -ClassName Msvm_ComputerSystem -Filter "Name='$guid'"
    $service = Get-CimInstance -Namespace $ns -ClassName Msvm_VirtualSystemManagementService
    $settings = Get-CimAssociatedInstance $system -ResultClassName Msvm_VirtualSystemSettingData |
        Where-Object VirtualSystemType -eq 'Microsoft:Hyper-V:System:Realized'
    $keyboard = Get-CimAssociatedInstance $system -ResultClassName Msvm_Keyboard
    $mouse = Get-CimAssociatedInstance $system -ResultClassName Msvm_SyntheticMouse
    $kvp = Get-CimAssociatedInstance $system -ResultClassName Msvm_KvpExchangeComponent
    $out = [Console]::OpenStandardOutput()
    function Say($text) { $b = [Text.Encoding]::ASCII.GetBytes($text + "`n"); $out.Write($b, 0, $b.Length); $out.Flush() }
    $queue = [Collections.Concurrent.ConcurrentQueue[string]]::new()
    $reader = [powershell]::Create().AddScript({
        param($q)
        while ($null -ne ($line = [Console]::In.ReadLine())) { $q.Enqueue($line) }
        $q.Enqueue('quit')
    }).AddArgument($queue)
    $null = $reader.BeginInvoke()
    Say 'N running'
    $width = 0; $height = 0; $tick = 0; $paused = $false; $point = $null; $ready = $false; $warned = $false
    :session while ($true) {
        $line = $null; $burst = 0
        while ($true) {
            $more = $queue.TryDequeue([ref]$line)
            $part = @(if ($more) { $line -split ' ' })
            # A file copy carries two paths, which may hold spaces, between tabs.
            if ($more -and $line.StartsWith("copy`t")) { $part = @($line -split "`t") }
            if ($part[0] -in 'move','button','wheel' -and -not $ready) {
                # shortcut: synthetic mouse only, so a guest without Hyper-V's mouse driver gets no
                # pointer. Msvm_Ps2Mouse is not the way out: it hands a guest about one report a second
                # (see docs/GUESTS.md). A pointer for those guests needs another input channel.
                if ($part[0] -ne 'move' -and -not $warned) {
                    $warned = $true
                    Say 'M No pointer: this guest has not started a Hyper-V mouse driver. Use the keyboard.'
                }
                continue
            }
            # Moves arrive faster than WMI takes them. Only the last one before another command is sent.
            if ($part[0] -eq 'move') { $point = $part; continue }
            try {
                if ($point) {
                    $at = $point; $point = $null
                    $null = Invoke-CimMethod -InputObject $mouse -MethodName SetAbsolutePosition -Arguments @{
                        HorizontalPosition = [int32]$at[1]; VerticalPosition = [int32]$at[2] }
                }
                if (-not $more) { break }
                switch ($part[0]) {
                    'button' {
                        $null = Invoke-CimMethod -InputObject $mouse -MethodName SetButtonState -Arguments @{
                            ButtonIndex = [uint32]$part[1]; IsDown = $part[2] -eq '1' }
                    }
                    'wheel' {
                        $null = Invoke-CimMethod -InputObject $mouse -MethodName SetScrollPosition -Arguments @{
                            ScrollPositionDelta = [int32]$part[1] }
                    }
                    'key' {
                        $method = if ($part[2] -eq '1') { 'PressKey' } else { 'ReleaseKey' }
                        $null = Invoke-CimMethod -InputObject $keyboard -MethodName $method -Arguments @{ keyCode = [uint32]$part[1] }
                    }
                    'cad' { $null = Invoke-CimMethod -InputObject $keyboard -MethodName TypeCtrlAltDel }
                    'pause' { Suspend-VM -VM $machine; $paused = $true; Say 'N paused' }
                    'resume' { Resume-VM -VM $machine; $paused = $false; Say 'N running' }
                    'link' {
                        if (-not $nic) { }
                        elseif ($part[1] -eq '1') { Connect-VMNetworkAdapter -VMNetworkAdapter $nic -SwitchName $uplink.Name; Say 'M Network connected' }
                        else { Disconnect-VMNetworkAdapter -VMNetworkAdapter $nic; Say 'M Network disconnected' }
                    }
                    'copy' {
                        # The Guest Service Interface stays off until a file is first sent. Its name is localized, its ID is not.
                        $channel = Get-VMIntegrationService -VM $machine | Where-Object Id -like '*\6C09BB55-D683-4DA0-8931-C9BF705F6480'
                        if (-not $channel.Enabled) { Enable-VMIntegrationService -VMIntegrationService $channel }
                        $wait = 0
                        while ((Get-VMIntegrationService -VM $machine | Where-Object Id -eq $channel.Id).PrimaryOperationalStatus -ne 'Ok' -and $wait++ -lt 20) {
                            Start-Sleep -Milliseconds 250
                        }
                        if ($wait -gt 20) { throw 'no file copy daemon' }
                        Copy-VMFile -VM $machine -SourcePath $part[1] -DestinationPath $part[2] -FileSource Host -ErrorAction Stop
                        Say "M Sent $((Get-Item -LiteralPath $part[1]).Length) bytes to $($part[2]) in the guest"
                    }
                    'reset' { Restart-VM -VM $machine -Force -Confirm:$false }
                    'shutdown' {
                        # A forced stop cuts the power of a guest without the shutdown service. Ask the service itself.
                        $guest = Get-CimAssociatedInstance $system -ResultClassName Msvm_ShutdownComponent
                        if (-not $guest -or $guest.OperationalStatus[0] -ne 2) { throw 'No shutdown service.' }
                        $asked = Invoke-CimMethod -InputObject $guest -MethodName InitiateShutdown -Arguments @{ Force = $true; Reason = 'BoxCraft' }
                        if ($asked.ReturnValue -notin 0, 4096) { throw 'The guest refused.' }
                    }
                    { $_ -in 'off','quit' } { break session }
                }
            } catch {
                $message = if ($part[0] -eq 'shutdown') { 'This guest has no shutdown service. Use Power off.' }
                    elseif ($part[0] -ne 'copy') { "$_" }
                    elseif ("$_" -eq 'no file copy daemon') { "The guest is not running Hyper-V's file copy daemon. Nothing was sent. Start the daemon and send again." }
                    elseif ("$_" -match 'in the guest: (.+?) \(0x') { 'The guest did not take the file: ' + $Matches[1].TrimEnd('.') + '. An existing file is never replaced, and the folder must exist.' }
                    else { "$_" }
                Say ('E ' + ($message -replace '\s+', ' '))
            }
            # Typed text queues keys for many seconds. Draw a frame between bursts.
            if (++$burst -ge 40) { break }
        }
        try {
            if (($tick++ % 10) -eq 0) {
                if ((Get-VM -Id $machine.Id).State -eq 'Off') { break }
                # Enabled (2) once a guest driver opens the synthetic mouse. Firmware and DOS never do.
                $ready = (Get-CimInstance -InputObject $mouse).EnabledState -eq 2
                if ($ready -and $warned) { $warned = $false; if (-not $paused) { Say 'N running' } }
                # A Generation 1 VM has two heads. The emulated one keeps its last size after the guest leaves it.
                $head = Get-CimInstance -Namespace $ns -ClassName Msvm_VideoHead |
                    Where-Object { $_.SystemName -eq $guid -and $_.CurrentHorizontalResolution -gt 0 } |
                    Sort-Object { $_.EnabledState -ne 2 } | Select-Object -First 1
                if ($head) { $width = $head.CurrentHorizontalResolution; $height = $head.CurrentVerticalResolution }
                # What the guest's key-value daemon reports, when it runs one. Read only, and sent when it changes.
                if ($kvp -and ($tick % 30) -eq 1) {
                    try {
                        $pair = @{}
                        foreach ($item in (Get-CimInstance -InputObject $kvp).GuestIntrinsicExchangeItems) {
                            $fields = ([xml]$item).INSTANCE.PROPERTY
                            $pair[[string]($fields | Where-Object NAME -eq 'Name').VALUE] = [string]($fields | Where-Object NAME -eq 'Data').VALUE
                        }
                        $guest = 'G ' + (@('OSName','OSMajorVersion','FullyQualifiedDomainName','NetworkAddressIPv4','NetworkAddressIPv6' |
                            ForEach-Object { "$($pair[$_])" -replace '[\x00-\x1f]', ' ' }) -join "`t")
                        if ($pair['OSName'] -and $guest -ne $told) { $told = $guest; Say $guest }
                    } catch { }
                }
            }
            if ($width -gt 0 -and -not $paused) {
                $image = (Invoke-CimMethod -InputObject $service -MethodName GetVirtualSystemThumbnailImage -Arguments @{
                    TargetSystem = $settings; WidthPixels = [uint16]$width; HeightPixels = [uint16]$height }).ImageData
                if ($image) { Say "F $width $height $($image.Length)"; $out.Write($image, 0, $image.Length); $out.Flush() }
            }
        } catch {
            # Requests fail some seconds before Hyper-V reports that a guest powered itself off. That is a normal end.
            $wait = 0
            while ((Get-VM -Id $machine.Id).State -eq 'Running' -and $wait++ -lt 20) { Start-Sleep -Milliseconds 500 }
            if ($wait -gt 20) { throw }
            break
        }
        Start-Sleep -Milliseconds 50
    }
    $ended = $true
} catch {
    # The desktop shows this line as the reason a console never started.
    if ($env:BOXCRAFT_ACTION -eq 'console') { [Console]::Out.WriteLine('E ' + ("$_" -replace '\s+', ' ')) }
    throw
} finally {
    # Only the VM returned from this invocation of New-VM can be removed.
    if ($null -ne $machine) {
        $owned = Get-VM -Id $machine.Id
        if ($owned.State -ne 'Off') { Stop-VM -VM $owned -TurnOff -Force -Confirm:$false -WarningAction SilentlyContinue }
        Remove-VM -VM $owned -Force -Confirm:$false
    }
    # The stdin reader keeps PowerShell alive after the guest is gone. Exit so the app sees the session end.
    if ($reader) { [Environment]::Exit([int](-not $ended)) }
}
