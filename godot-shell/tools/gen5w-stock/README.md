# gen5w-stock

Fallback stock emulator. The primary one is `../tcc803x-qemu`: the stock 3.18 kernel on a modelled
TCC803x, faster, snapshots, the micom link (car data from `micom-fake`) and the UI-flow driver. Use this
one only for what that cannot do yet (it boots a Linux 4.4 on `virt` instead of the stock kernel), or to
cross-check a screenshot.

Boot the stock Kia EV6 (Mobis Gen5W, Android 4.4.2 `KVT49L`, armv7) firmware under
the third-party `gen5w-emulator` (QEMU `virt`, Cortex-A7, TCG in Docker) to take
golden-reference screenshots of the stock apps at 1920x720.

The emulator's firmware templates are private, so the three template files are
rebuilt here from local inputs. Nothing Kia-derived is committed; every script
generates its output under `$WORK` (keep it outside the repo or under the
gitignored `godot-shell/ref/`).

| file                                                     | role                                                                                                             |
| -------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------- |
| `Dockerfile`                                             | build image (Ubuntu 20.04, armhf gcc 9, e2fsprogs, gdisk)                                                        |
| `build-kernel.sh`, `gen5w.config`, `kernel-backports.sh` | Linux 4.4.302 `zImage` from kernel.org                                                                           |
| `build-ramdisk.sh`, `ramdisk-overlay/`                   | stock `boot.img` ramdisk plus the emulator changes                                                               |
| `build-emmc.sh`                                          | GPT eMMC around the decrypted V015 `system.ext4` (`DATA_MIB`/`CACHE_MIB` resize `data`/`cache`, default 520/278) |
| `swap-rb.py`                                             | swap red/blue of a screenshot (see below)                                                                        |
| `emulator-macos.patch`                                   | `emuctl image-import` on macOS (`cp -c` instead of GNU `cp` flags)                                               |
| `screenshots.sh`                                         | consent/first-run click-through and screenshots                                                                  |

## Reproduce

```sh
W=/path/to/work
export WORK=$W
./build-kernel.sh
BOOT_IMG=/path/to/boot.img ./build-ramdisk.sh            # decrypted stock boot.img
EMU=/path/to/gen5w-emulator SYSTEM_EXT4=/path/to/system.ext4 ./build-emmc.sh   # decrypted V015
mkdir -p $W/tpl && cp -c $W/image/emmc.img $W/tpl/ && cp $W/zImage $W/ramdisk.cpio.gz $W/tpl/
# in a copy of the emulator, with emulator-macos.patch applied (patch -p1):
export EMUCTL_STATE=/tmp/g5w/state EMUCTL_IMAGES=/tmp/g5w/images   # short: unix socket path limit
emuctl image-import ev6-V015 $W/tpl --firmware V015
emuctl build
./screenshots.sh ev6-V015 /path/to/out
```

## Why the kernel is 4.4, not the vendor 3.18.48

The vendor's open-source kernel tree is a stripped release: no
`arch/arm/Kconfig`, no `mach-virt`, no Telechips code. It cannot be configured.
Mainline 7.x has no `logger` or `alarm-dev`. The emulator requires modern
virtio-mmio (`force-legacy=false`) and `virtio-input`, which 3.18 lacks, so the
kernel is 4.4 LTS with `logger` and `alarm-dev` backported from 3.18.140
(`kernel-backports.sh`). The stock liblog also opens `/dev/log/mobis`, so a fifth
log buffer is added; without it every `ALOG*` call from a non-root process is
silently dropped.

## What the ramdisk changes

- `fstab.tcc803x`/`init.*.rc`: `/dev/block/platform/bdm/by-name/X` becomes `/dev/block/vdaN` (GPT order of `build-full-emmc.sh`); `discard`, `check`, `encryptable` dropped.
- `/sbin/busybox` (Ubuntu static armhf) for `emuctl exec`; `init_wrap.sh` just execs `/init`.
- `console` service runs as root (emuctl exec talks to it).
- `default.prop`: `ro.kernel.qemu=1`, `ro.kernel.qemu.gles=0` (libEGL then falls back to the software `libGLES_android`), `ro.secure=0`.
- `init.emu.rc`: tmpfs over `/system/vendor/lib/egl` (hides the Mali EGL, which aborts SurfaceFlinger without `/dev/mali`); `gralloc.default` bind-mounted over `gralloc.tcc803x`, `/dev/null` over `hwcomposer.tcc803x` so SurfaceFlinger composes into the bochs fbdev.
- `build-emmc.sh` additionally formats the `log` partition: the stock fstab mounts it and `mount_all` stops at the first failure, leaving `/data` unmounted.

Kernel needs `FRAMEBUFFER_CONSOLE`: without it nothing programs the bochs mode and QMP screendumps are 640x480 black.

## State

Boots to the launcher in about 45 s with `emuctl` (4 vCPUs). Consent screen, first-run
setup, EV home widget, FM radio, home settings, voice memo, user profile all render.

- `com.mobis.welcome` covers everything with a black overlay until the micom reports
  in; `screenshots.sh` force-stops it.
- `com.hkmc.daudio.app.ev3/.MainActivity` starts and finishes at once: TAppEV3 logs
  `Ignore Ev Data Update. Service is not in ignition on`, i.e. it wants the vehicle
  service (`com.hkmc.telematics.service`, fed by `micomd` over `/dev/ttyTCC2` and the
  CAN managers) to report ignition on. Battery shows 0 % and range `--- km` meanwhile.
- No netfilter beyond basics, no audio, no GPS/BT/radio hardware; `netd` logs iptables errors.

## Screenshot colours

The guest asks the fbdev for RGBA byte order and bochs ignores it, so `emuctl screenshot` has red and blue swapped.
`swap-rb.py in.png out.png` fixes that (needs Pillow).

## Performance

`emuctl` runs QEMU (`virt`, Cortex-A7, 4 vCPUs, 2 GiB, `tcg,thread=multi,tb-size=512`) in Docker. The same command line run natively
on an Apple-silicon Mac (raw `disk.raw` with `snapshot=on`, serial console over a unix socket, boot polled with
`getprop sys.boot_completed`), host idle, wall seconds from QEMU start to `sys.boot_completed=1`, N=2 each:

| QEMU                                           | boot         | `input tap` |
| ---------------------------------------------- | ------------ | ----------- |
| Docker (`emuctl`, earlier measurement)         | ~45 s        | n/a         |
| native Homebrew 11.1.3                         | 42.8, 43.0 s | 1.2 s       |
| native 10.0.3 (the `tools/tcc803x-qemu` build) | 37.4, 38.8 s | 1.2 s       |

So native is not slower than Docker (the earlier 75 s native figure was not reproduced) and a plain `emuctl`-free run is a few seconds
faster. The guest clock equals wall time. This path is already near the floor for TCG: 4 vCPUs, no discard/dexopt stalls, no
`-d` logging. The stock-kernel machine (`tools/tcc803x-qemu`) now boots in 55-57 s with 4 vCPUs, so the two are within 1.5x; its README has the
breakdown and the `savevm`/`loadvm` snapshot recipe (boot once, resume in about a second), which should work here too with a
qcow2 disk (`bochs-display`, `virtio-*` and `intel-hda` have migration state) but was not tried.
