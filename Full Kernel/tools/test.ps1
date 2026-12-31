<#
.SYNOPSIS
  The full check: unit tests, clippy, build, and real boots in QEMU.

.DESCRIPTION
  1. cargo test       - ELF parser, page-table builder, boot protocol (host)
  2. cargo clippy     - libraries, bootloader (UEFI target), kernel (bare metal)
  3. tools\build.ps1  - builds build\esp
  4. boot tests       - 256 MiB, 6 GiB (RAM above 4 GiB), deliberate faults,
                        SATA + NVMe storage (with a reboot), PS/2 and USB input,
                        and a boot with
                        the kernel file missing (must fail cleanly)
#>
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
$failed = @()
function Step($name, [scriptblock]$body) {
    Write-Host "`n=== $name" -ForegroundColor Cyan
    & $body
    if ($LASTEXITCODE -ne 0) { $script:failed += $name; Write-Host "FAILED: $name" -ForegroundColor Red }
}
try {
    Step 'user programs' { & (Join-Path $PSScriptRoot 'build_user.ps1'); $global:LASTEXITCODE = 0 }
    Step 'unit tests' { cargo test }
    Step 'clippy (libraries)' { cargo clippy --all-targets -- -D warnings }
    Step 'clippy (bootloader)' { cargo clippy --release -p nova-boot --target x86_64-unknown-uefi -- -D warnings }
    Step 'clippy (kernel)' { cargo clippy --release -p nova-kernel --target x86_64-unknown-none -- -D warnings }
    Step 'build' { & (Join-Path $PSScriptRoot 'build.ps1'); $global:LASTEXITCODE = 0 }
    Step 'boot 256M' { python -I tools\boot_test.py --memory 256M }
    Step 'boot 6G' { python -I tools\boot_test.py --memory 6G }

    # Stage 2: for each deliberate fault, build a test kernel and check the
    # crash report names the right exception (and the right stack, for #DF).
    $faults = @(
        @{ Kind = 'div';   Expect = @('NOVA KERNEL EXCEPTION', '#DE divide error') },
        @{ Kind = 'ud';    Expect = @('NOVA KERNEL EXCEPTION', '#UD invalid opcode') },
        @{ Kind = 'gp';    Expect = @('NOVA KERNEL EXCEPTION', '#GP general protection fault') },
        @{ Kind = 'pf';    Expect = @('NOVA KERNEL EXCEPTION', '#PF page fault', '0xffffc00000000000', 'page not present, read') },
        @{ Kind = 'df';    Expect = @('NOVA KERNEL EXCEPTION', '#DF double fault', 'handler ran on IST 1') },
        @{ Kind = 'stack'; Expect = @('NOVA KERNEL EXCEPTION', '#DF double fault', 'handler ran on IST 1') },
        @{ Kind = 'nmi';   Expect = @('NOVA KERNEL EXCEPTION', 'NMI non-maskable interrupt', 'handler ran on IST 2') },
        @{ Kind = 'panic'; Expect = @('NOVA KERNEL PANIC', 'deliberate panic') },
        @{ Kind = 'null';  Expect = @('#PF page fault', '0x0000000000000000', 'page not present, read') },
        @{ Kind = 'lowmem'; Expect = @('#PF page fault', '0x0000000000100000', 'page not present, read') },
        @{ Kind = 'ro';    Expect = @('#PF page fault', 'protection violation, write') },
        @{ Kind = 'nx';    Expect = @('#PF page fault', 'instruction fetch') },
        @{ Kind = 'stray'; Expect = @('irq: stray interrupt on vector 0x81', 'NOVA KERNEL READY') },
        @{ Kind = 'tdiv';  Expect = @('NOVA KERNEL EXCEPTION', '#DE divide error', 'on CPU', ', thread ') },
        @{ Kind = 'tstack'; Expect = @('NOVA KERNEL EXCEPTION', '#DF double fault', 'handler ran on IST 1', ', thread ') },
        @{ Kind = 'hang';  Expect = @('smp: all 4 CPUs online', 'hanging here on purpose') }
    )
    try {
        foreach ($f in $faults) {
            Step "fault: $($f.Kind)" {
                & (Join-Path $PSScriptRoot 'build.ps1') -Fault $f.Kind
                [string[]]$a = @('-I', 'tools\boot_test.py', '--shot', "fault_$($f.Kind)")
                foreach ($e in $f.Expect) { $a += @('--expect', $e) }
                python @a
            }
        }
        # Real-hardware preparation: x2APIC mode (what some firmware hands over) with
        # the CPU start-up code moved off 0x8000, and the no-disks build.
        Step 'x2APIC + start-up code at 0x70000: boot, mouse, shell, user programs' {
            & (Join-Path $PSScriptRoot 'build.ps1') -X2Apic -ApPage 70
            python -I tools\boot_test.py --fresh-disk --mouse --shell --user --shot x2apic
            if ($LASTEXITCODE -eq 0 -and -not (Select-String -Quiet -Path build\serial.log -Pattern 'x2APIC \(MSR\) mode')) { Write-Host 'x2APIC mode was not used'; $global:LASTEXITCODE = 1 }
            if ($LASTEXITCODE -eq 0 -and -not (Select-String -Quiet -Path build\serial.log -Pattern 'start-up code at physical 0x70000')) { Write-Host 'the start-up code did not move'; $global:LASTEXITCODE = 1 }
        }
        Step 'no-disks build: no disk controller is touched' {
            & (Join-Path $PSScriptRoot 'build.ps1') -NoDisks
            python -I tools\boot_test.py --fresh-disk --shell --forbid 'ahci: disk' --forbid 'nvme: ' --expect 'NO-DISKS build' --expect 'no NovaFS on any disk' --expect 'shell: ready'
        }
        Step 'no-disks build with -SkipSetup: setup stays away' {
            & (Join-Path $PSScriptRoot 'build.ps1') -NoDisks -SkipSetup
            python -I tools\boot_test.py --fresh-disk --shell --forbid 'setup: shown'
        }
        # The safety net (build.ps1 -Safe): a crash, a boot that never finishes and a frozen
        # desktop each end with the machine reset (QEMU runs with -no-reboot, so a reset
        # makes it exit); a key press stops the countdown; a normal boot never trips it.
        Step 'safety: a crash resets the machine' {
            & (Join-Path $PSScriptRoot 'build.ps1') -Fault div -Safe 3
            python -I tools\boot_test.py --shot safe_crash --expect 'NOVA KERNEL EXCEPTION' --expect 'safety: resetting the machine now' --expect-exit
        }
        Step 'safety: a panic resets the machine' {
            & (Join-Path $PSScriptRoot 'build.ps1') -Fault panic -Safe 3
            python -I tools\boot_test.py --shot safe_panic --expect 'NOVA KERNEL PANIC' --expect 'safety: resetting the machine now' --expect-exit
        }
        Step 'safety: a key press stops the countdown' {
            & (Join-Path $PSScriptRoot 'build.ps1') -Fault panic -Safe 4
            python -I tools\boot_test.py --shot safe_cancel --expect 'NOVA KERNEL PANIC' --expect 'safety: restarting the machine in' --then-key
        }
        Step 'safety: a boot that never reaches READY resets the machine' {
            & (Join-Path $PSScriptRoot 'build.ps1') -Fault hang -Safe '3,8,6'
            python -I tools\boot_test.py --shot safe_bootstuck --expect 'NOVA WATCHDOG: BOOT STUCK' --expect 'safety: resetting the machine now' --expect-exit
        }
        Step 'safety: a frozen desktop resets the machine' {
            & (Join-Path $PSScriptRoot 'build.ps1') -Fault deskhang -Safe '3,60,6'
            python -I tools\boot_test.py --shot safe_deskstuck --expect 'NOVA WATCHDOG: DESKTOP STUCK' --expect 'safety: resetting the machine now' --expect-exit
        }
        foreach ($what in 'unlit', 'hang', 'gone') {
            Step "asking for every monitor: $what" {
                & (Join-Path $PSScriptRoot 'build.ps1') -ScreenTest $what
                python -I tools\ask_screens_test.py $what
            }
        }
        Step 'login: locked at boot, wrong/right password, lock, Ctrl+Alt+L, passwd' {
            & (Join-Path $PSScriptRoot 'build.ps1') -TestPassword 'Nova-pass1'
            python -I tools\boot_test.py --fresh-disk --login 'Nova-pass1' --shot login
        }
        Step 'safety on, normal use: never trips' {
            & (Join-Path $PSScriptRoot 'build.ps1') -Safe '3,8,6'
            python -I tools\boot_test.py --fresh-disk --mouse --shell --nsh --desktop --user --forbid 'safety: restarting' --forbid 'WATCHDOG' --shot safe_normal
        }
    }
    finally {
        & (Join-Path $PSScriptRoot 'build.ps1')   # back to the normal kernel
    }
    Step 'first run: setup, power cut and resume, password, recovery key, browser, five boots' { python -I tools\first_run_test.py }
    Step 'two monitors' { python -I tools\monitors_test.py }
    Step 'shell language, own commands, protection, backgrounds' { python -I tools\shell_test.py }
    Step 'Vexa: pages, forms, pictures, tabs, bad pages' { python -I tools\vexa_test.py }
    Step 'storage 1: format, install, write files' { python -I tools\boot_test.py --fresh-disk --disk-phase 1 }
    Step 'storage 2: reboot, files persist' { python -I tools\boot_test.py --disk-phase 2 }
    Step 'NVMe 1: format, install, write files' { python -I tools\boot_test.py --fresh-disk --disk-phase 1 --disk-kind nvme }
    Step 'NVMe 2: reboot, files persist' { python -I tools\boot_test.py --disk-phase 2 --disk-kind nvme }
    Step 'NVMe with 4 KiB sectors 1' { python -I tools\boot_test.py --fresh-disk --disk-phase 1 --disk-kind nvme --nvme-block 4096 }
    Step 'NVMe with 4 KiB sectors 2' { python -I tools\boot_test.py --disk-phase 2 --disk-kind nvme --nvme-block 4096 }
    Step 'normal boot + mouse + keyboard/shell + nsh + desktop' { python -I tools\boot_test.py --fresh-disk --mouse --shell --nsh --desktop --user --shot desktop }
    Step 'TLS: good certificates connect, bad ones are refused (host, OpenSSL)' { python -I tools\test_tls.py }
    Step 'network: virtio-net, DHCP, ping, DNS, dhcp again, HTTP and HTTPS over TCP' {
        python -I tools\test_tls.py --pki build\test-tls
        $env:NOVA_TEST_ROOT = (Resolve-Path build\test-tls\root-ec.der).Path
        try {
            & (Join-Path $PSScriptRoot 'build.ps1')
            python -I tools\boot_test.py --fresh-disk --shell --net --https-pki build\test-tls --shot net
        }
        finally {
            Remove-Item Env:NOVA_TEST_ROOT
            & (Join-Path $PSScriptRoot 'build.ps1')
        }
    }
    Step 'apps: desktop icons, marquee, double-click, Calculator, Notes, Settings, maximise/resize, /system' { python -I tools\boot_test.py --fresh-disk --mouse --apps --shot apps }
    Step 'USB keyboard + mouse, no PS/2 (like a laptop), desktop' { python -I tools\boot_test.py --fresh-disk --no-ps2 --usb --mouse --shell --desktop --user --shot usb }
    Step 'USB at 6G (DMA above 4 GiB)' { python -I tools\boot_test.py --memory 6G --usb --mouse --shell }

    $kernel = 'build\esp\NOVA\KERNEL.ELF'
    Move-Item $kernel "$kernel.hold" -Force
    try {
        Step 'missing kernel fails cleanly' { python -I tools\boot_test.py --expect 'Returning to the firmware' }
    }
    finally {
        Move-Item "$kernel.hold" $kernel -Force
    }
}
finally {
    Pop-Location
}

if ($failed.Count) {
    Write-Host "`n$($failed.Count) step(s) failed: $($failed -join ', ')" -ForegroundColor Red
    exit 1
}
Write-Host "`nAll checks passed." -ForegroundColor Green
