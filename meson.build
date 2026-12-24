# SPDX-License-Identifier: GPL-2.0-only

project('libre213x',
  version: '0.8.0',
  license: 'GPL-2.0-only',
  meson_version: '>= 1.1',
)

py3 = find_program('python3', required: true)
workspace_manifest = meson.project_source_root() / 'Cargo.toml'
cargo_target_dir = meson.project_build_root() / 'cargo-target'

cargo_build_py = '''
import os, pathlib, shutil, subprocess, sys, tempfile
cargo, manifest, tdir, prof, offline_arg, pkg, bname, out_arg = sys.argv[1:9]
tpath, dst = pathlib.Path(tdir).resolve(), pathlib.Path(out_arg)
env = os.environ.copy()
if not env.get("CARGO_HOME"):
    env.pop("CARGO_HOME", None)
    if not (env.get("HOME") or env.get("USERPROFILE")):
        env["CARGO_HOME"] = str(tpath / "cargo-home")
env["CARGO_TARGET_DIR"] = str(tpath)
cmd = [cargo, "build", "--manifest-path", manifest, "--target-dir", str(tpath), "-p", pkg, "--bin", bname]
cmd += ["--release"] if prof == "release" else ([] if prof == "debug" else ["--profile", prof])
if offline_arg == "1" or env.get("CARGO_NET_OFFLINE", "").strip().lower() in ("1", "true", "yes"):
    cmd.append("--frozen")
rc = subprocess.call(cmd, env=env)
if rc != 0:
    raise SystemExit(rc)
pdir = tpath / prof
ext = ".exe" if sys.platform == "win32" else ""
src = pdir / (bname if bname.endswith(".exe") else bname + ext)
if not src.is_file():
    src = pdir / bname
if not (dst.is_file() and src.stat().st_size == dst.stat().st_size and src.read_bytes() == dst.read_bytes()):
    dst.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp = tempfile.mkstemp(prefix="." + dst.name + ".", suffix=".tmp", dir=str(dst.parent))
    os.close(fd)
    try:
        shutil.copy2(src, tmp)
        os.replace(tmp, dst)
    except BaseException:
        if os.path.exists(tmp):
            os.unlink(tmp)
        raise
'''

cargo_found = false
cargo_offline_arg = get_option('cargo_offline') ? '1' : '0'
cargo_build_prefix = []
if not get_option('host').disabled()
  cargo_req = get_option('host').enabled()
  cargo = find_program('cargo', required: cargo_req)
  cargo_found = cargo.found()
  if cargo_found
    cargo_build_prefix = [
      py3, '-c', cargo_build_py,
      cargo.full_path(),
      workspace_manifest,
      cargo_target_dir,
    ]
  endif
endif

build_host = false
ms213x_bin = disabler()
ms213x_bin_path = ''

selected_variants = []

install_udev = get_option('udev').enabled() or (
  get_option('udev').auto() and host_machine.system() == 'linux'
)

if not get_option('host').disabled() and cargo_found
  build_host = true
endif

if build_host
  exe_name = host_machine.system() == 'windows' ? 'ms213xtool.exe' : 'ms213xtool'
  host_cargo_profile = get_option('cargo_profile')

  ms213x_bin = custom_target(
    'ms213xtool',
    output: exe_name,
    command: cargo_build_prefix + [
      host_cargo_profile,
      cargo_offline_arg,
      'ms213xtool',
      'ms213xtool',
      '@OUTPUT@',
    ],
    build_by_default: true,
    build_always_stale: true,
    install: true,
    install_dir: get_option('bindir'),
  )
  ms213x_bin_path = meson.current_build_dir() / exe_name

  cargo_test_args = [
    'test',
    '--manifest-path', workspace_manifest,
    '-p', 'ms213xtool',
    '--target-dir', cargo_target_dir,
  ]
  if host_cargo_profile == 'release'
    cargo_test_args += ['--release']
  endif
  if get_option('cargo_offline')
    cargo_test_args += ['--frozen']
  endif

  test(
    'host-cargo-test',
    cargo,
    args: cargo_test_args,
    env: {'CARGO_TARGET_DIR': cargo_target_dir},
    depends: [ms213x_bin],
    suite: 'host',
    timeout: 300,
  )
endif
fs = import('fs')

build_firmware = false
fw_artifacts_dir = meson.current_build_dir() / 'artifacts'
fw_bin_targets = []
fw_stage_target = disabler()

fw_opt = get_option('firmware')
if not fw_opt.disabled()
  fw_req = fw_opt.enabled()
  sdcc = find_program('sdcc', version: '>= 4.6.0', required: fw_req)
  sdas8051 = find_program('sdas8051', required: fw_req)
  sdld = find_program('sdld', required: fw_req)
  sdobjcopy = find_program('sdobjcopy', required: fw_req)

  if sdcc.found() and sdas8051.found() and sdld.found() and sdobjcopy.found()
    sdcc_lib_huge = get_option('sdcc_lib_huge')
    if sdcc_lib_huge == ''
      lib_huge_cands = []
      sdcc_dirs = run_command(
        sdcc,
        '--model-huge',
        '--print-search-dirs',
        check: false,
      )
      if sdcc_dirs.returncode() == 0
        in_libdir = false
        foreach raw_line : sdcc_dirs.stdout().strip().split('\n')
          line = raw_line.strip()
          if line == ''
            continue
          endif
          if line.endswith(':')
            in_libdir = (line == 'libdir:')
            continue
          endif
          if in_libdir
            lib_huge_cands += [line]
          endif
        endforeach
      endif
      lib_huge_cands += [
        fs.parent(fs.parent(sdcc.full_path())) / 'share' / 'sdcc' / 'lib' / 'huge',
        '/usr/share/sdcc/lib/huge',
        '/usr/local/share/sdcc/lib/huge',
      ]
      foreach cand : lib_huge_cands
        if sdcc_lib_huge == '' and fs.is_file(cand / 'mcs51.lib')
          sdcc_lib_huge = cand
        endif
      endforeach
    endif

    if sdcc_lib_huge == ''
      if fw_req
        error('Could not locate SDCC lib/huge directory; pass -Dsdcc_lib_huge=<dir>')
      else
        warning('SDCC lib/huge directory not found; disabling firmware build')
      endif
    else
      build_firmware = true
    endif
  endif
endif

if build_firmware
  fw_tool_profile = get_option('cargo_profile') == 'release' ? 'release' : 'fwtest'
  emu_exe_name = host_machine.system() == 'windows' ? 'ms213x-test.exe' : 'ms213x-test'
  mkimage_py = files('tools/mkimage.py')
  mkimage_path = meson.current_source_dir() / 'tools' / 'mkimage.py'
  check_static_path = meson.current_source_dir() / 'tools' / 'check_static.py'
  test_check_static_path = meson.current_source_dir() / 'tests' / 'test_check_static.py'
  gen_fw_data_py = files('tools/gen_fw_data.py')
  gen_fw_data_path = meson.current_source_dir() / 'tools' / 'gen_fw_data.py'

  test(
    'fw-check-static-selftest',
    py3,
    args: ['-B', test_check_static_path, '-v'],
    env: {'MESON_BUILD_ROOT': meson.project_build_root()},
    suite: 'firmware',
    timeout: 60,
  )

  fw_gen_usb = custom_target(
    'fw-gen-usb-desc',
    input: files('firmware/data/usb_descriptors.json'),
    output: ['usb_desc_gen.h', 'uvc_tables_gen.h'],
    depend_files: gen_fw_data_py,
    command: [py3, '-B', gen_fw_data_path, 'usb_desc', '@INPUT@', '@OUTPUT0@', '@OUTPUT1@'],
  )
  fw_gen_edid = custom_target(
    'fw-gen-edid',
    input: files('firmware/data/edid_fallback.json'),
    output: 'edid_fallback_gen.h',
    depend_files: gen_fw_data_py,
    command: [py3, '-B', gen_fw_data_path, 'edid', '@INPUT@', '@OUTPUT@'],
  )
  fw_gen_mjpeg = custom_target(
    'fw-gen-mjpeg-qtab',
    input: files('firmware/data/mjpeg_qtab.json'),
    output: 'mjpeg_qtab_gen.h',
    depend_files: gen_fw_data_py,
    command: [py3, '-B', gen_fw_data_path, 'mjpeg', '@INPUT@', '@OUTPUT@'],
  )
  fw_gen_modes = custom_target(
    'fw-gen-video-modes',
    input: files('firmware/data/video_modes.json'),
    output: 'video_modes_gen.h',
    depend_files: gen_fw_data_py,
    command: [py3, '-B', gen_fw_data_path, 'video_modes', '@INPUT@', '@OUTPUT@'],
  )
  fw_gen_hdrs = [fw_gen_usb, fw_gen_edid, fw_gen_mjpeg, fw_gen_modes]

  has_emu = false
  emu_bin = disabler()
  emu_test_arg = ''
  emu_deps = []
  if cargo_found
    emu_bin = custom_target(
      'ms213x-test',
      output: emu_exe_name,
      command: cargo_build_prefix + [
        fw_tool_profile,
        cargo_offline_arg,
        'libre213x-tests',
        'ms213x-test',
        '@OUTPUT@',
      ],
      build_by_default: false,
      build_always_stale: true,
      install: false,
    )
    emu_test_arg = meson.current_build_dir() / emu_exe_name
    emu_deps = [emu_bin]
    has_emu = true
  else
    sys_emu = find_program('ms213x-test', required: false)
    if sys_emu.found()
      emu_bin = sys_emu
      emu_test_arg = sys_emu.full_path()
      has_emu = true
    endif
  endif

  fw_headers = files(
    'firmware/include/audio.h',
    'firmware/include/audio_internal.h',
    'firmware/include/board.h',
    'firmware/include/cfg.h',
    'firmware/include/config.h',
    'firmware/include/dwc3.h',
    'firmware/include/edid_filter.h',
    'firmware/include/hdmi_rx.h',
    'firmware/include/hdmi_tx.h',
    'firmware/include/hid.h',
    'firmware/include/hud.h',
    'firmware/include/irq.h',
    'firmware/include/mjpeg.h',
    'firmware/include/ms213x.h',
    'firmware/include/nosig_overlay.h',
    'firmware/include/osd.h',
    'firmware/include/reg_audio.h',
    'firmware/include/reg_hdmi_rx.h',
    'firmware/include/reg_hdmi_tx.h',
    'firmware/include/reg_ops.h',
    'firmware/include/reg_sys.h',
    'firmware/include/reg_video.h',
    'firmware/include/scaler.h',
    'firmware/include/spi.h',
    'firmware/include/testgen.h',
    'firmware/include/uac.h',
    'firmware/include/usb.h',
    'firmware/include/usb_desc.h',
    'firmware/include/uvc.h',
    'firmware/include/video.h',
    'firmware/include/video_internal.h',
  )

  fw_isr_srcs = [
    'irq', 'sfr_win', 'spi', 'dwc3', 'usb', 'usb_desc',
    'cfg_blob', 'cfg', 'hid', 'uvc', 'uac',
  ]
  fw_bank0_v2_srcs = ['board_init', 'video_common', 'video_v2', 'scaler_v2', 'mjpeg', 'cfg_nvs']
  fw_bank0_v3_srcs = ['dwc3_init', 'video_v3', 'scaler_v3', 'audio_v3']
  fw_bank1_v2_srcs = ['hdmi_rx', 'edid', 'audio_common', 'audio_v2']
  fw_bank1_v3_srcs = ['video_common', 'hdmi_rx', 'audio_common', 'testgen', 'cfg_nvs']

  if build_host
    ms213x_test_env = {'MS213XTOOL': ms213x_bin_path, 'MS213X': ms213x_bin_path}
    ms213x_test_deps = [ms213x_bin]
    ms213x_test_flags = []
  else
    sys_ms213x = find_program('ms213xtool', required: false)
    if sys_ms213x.found()
      ms213x_test_env = {'MS213XTOOL': sys_ms213x.full_path(), 'MS213X': sys_ms213x.full_path()}
      ms213x_test_deps = []
      ms213x_test_flags = []
    else
      ms213x_test_env = {}
      ms213x_test_deps = []
      ms213x_test_flags = ['--no-ms213x']
    endif
  endif

  variant_specs = {
    'ms2130': {
      'target': 'ms2130', 'banked': 0, 's_series': 0, 'hdmi_tx': 0, 'ext_codec': 0,
      'pid': '0x2130U', 'cpu_mhz': '24U', 'qtab_zigzag': 1,
      'nosig': 0, 'raw_bypass': 0, 'spdif': 0, 'xu': 1, 'osd': 0,
      'default_policy': true, 'base_desc': true,
    },
    'ms2131': {
      'target': 'ms2131', 'banked': 0, 's_series': 0, 'hdmi_tx': 1, 'ext_codec': 1,
      'pid': '0x2131U', 'cpu_mhz': '24U', 'qtab_zigzag': 1,
      'nosig': 0, 'raw_bypass': 0, 'spdif': 0, 'xu': 1, 'osd': 0,
      'default_policy': true, 'base_desc': true,
    },
    'ms2130s': {
      'target': 'ms2130s', 'banked': 1, 's_series': 1, 'hdmi_tx': 0, 'ext_codec': 0,
      'pid': '0x2132U', 'cpu_mhz': '24U', 'qtab_zigzag': 0,
      'nosig': 0, 'raw_bypass': 0, 'spdif': 0, 'xu': 1, 'osd': 1,
      'default_policy': true, 'base_desc': true,
    },
    'ms2131s': {
      'target': 'ms2131s', 'banked': 1, 's_series': 1, 'hdmi_tx': 1, 'ext_codec': 1,
      'pid': '0x2133U', 'cpu_mhz': '48U', 'qtab_zigzag': 1,
      'nosig': 0, 'raw_bypass': 0, 'spdif': 0, 'xu': 1, 'osd': 1, 'uac_out': 1,
      'default_policy': true, 'base_desc': true,
    },
    'ms2131s-6ch': {
      'target': 'ms2131s', 'banked': 1, 's_series': 1, 'hdmi_tx': 1, 'ext_codec': 1,
      'pid': '0x2133U', 'cpu_mhz': '48U', 'qtab_zigzag': 1,
      'nosig': 0, 'raw_bypass': 0, 'spdif': 0, 'xu': 1, 'osd': 1, 'uac_6ch': 1, 'uac_out': 1,
      'default_policy': false, 'base_desc': false,
    },
    'ms2131s-hud': {
      'target': 'ms2131s', 'banked': 1, 's_series': 1, 'hdmi_tx': 1, 'ext_codec': 1,
      'pid': '0x2133U', 'cpu_mhz': '48U', 'qtab_zigzag': 1,
      'nosig': 0, 'raw_bypass': 0, 'spdif': 0, 'xu': 1, 'osd': 0, 'hud': 1, 'uac_out': 1,
      'default_policy': false, 'base_desc': false,
    },
  }

  chip_bases = {
    'ms2130': {
      'target': 'ms2130', 'banked': 0, 's_series': 0, 'hdmi_tx': 0, 'ext_codec': 0,
      'pid': '0x2130U', 'cpu_mhz': '24U', 'qtab_zigzag': 1,
    },
    'ms2131': {
      'target': 'ms2131', 'banked': 0, 's_series': 0, 'hdmi_tx': 1, 'ext_codec': 1,
      'pid': '0x2131U', 'cpu_mhz': '24U', 'qtab_zigzag': 1,
    },
    'ms2130s': {
      'target': 'ms2130s', 'banked': 1, 's_series': 1, 'hdmi_tx': 0, 'ext_codec': 0,
      'pid': '0x2132U', 'cpu_mhz': '24U', 'qtab_zigzag': 0,
    },
    'ms2131s': {
      'target': 'ms2131s', 'banked': 1, 's_series': 1, 'hdmi_tx': 1, 'ext_codec': 1,
      'pid': '0x2133U', 'cpu_mhz': '48U', 'qtab_zigzag': 1,
    },
  }

  composed_chip = get_option('chip')
  composed_splash = get_option('splash')
  if composed_chip != 'none'
    base = chip_bases[composed_chip]
    opt_xu = get_option('xu')
    opt_osd = get_option('osd') or composed_splash != ''
    opt_spdif = get_option('spdif')
    opt_uac_6ch_24bit = get_option('uac_6ch_24bit')
    opt_uac_6ch = get_option('uac_6ch') or opt_uac_6ch_24bit
    opt_uac_out = get_option('uac_out')
    opt_nosig = get_option('nosig')
    opt_hud = (opt_nosig == 'hud')
    opt_raw = get_option('raw_bypass')
    opt_out = get_option('name').strip()

    if opt_osd and base['s_series'] == 0
      error('-Dosd / -Dsplash (V3b flash OSD splash) is only supported on S-series chips (ms2130s, ms2131s)')
    endif
    if opt_hud and base['s_series'] == 0
      error('-Dnosig=hud (V3 diagnostic HUD) is only supported on S-series chips (ms2130s, ms2131s)')
    endif
    if opt_hud and opt_osd
      error('-Dnosig=hud and -Dosd / -Dsplash are mutually exclusive')
    endif
    if opt_uac_6ch_24bit and base['s_series'] == 0
      error('-Duac_6ch_24bit (48 kHz / 24-bit / 6ch UAC Alt 1) is only supported on S-series chips (ms2130s, ms2131s)')
    endif
    if opt_uac_6ch and base['s_series'] == 0
      error('-Duac_6ch (6ch-only UAC Alt 1, composite UVC+UAC+HID) is only supported on S-series chips (ms2130s, ms2131s)')
    endif
    if opt_uac_out and (base['s_series'] == 0 or base['ext_codec'] == 0)
      error('-Duac_out (UAC 1.0 Audio OUT EP 0x02) is only supported on ms2131s')
    endif
    if opt_spdif and base['hdmi_tx'] == 0
      error('-Dspdif (pin 73 SPDIFOUT) is only supported on LQFP-100 chips (ms2131, ms2131s)')
    endif
    if composed_splash != '' and not fs.is_file(composed_splash)
      error('-Dsplash file not found: ' + composed_splash)
    endif

    if opt_out != ''
      if opt_out.contains('/') or opt_out.contains('\\') or opt_out.contains('..')
        error('-Dname must be a plain basename without path separators')
      endif
      if opt_out.endswith('.bin')
        opt_out = opt_out.substring(0, -4)
      endif
      composed_name = opt_out
    else
      composed_name = composed_chip
      if opt_xu
        composed_name += '-xu'
      endif
      if opt_osd
        composed_name += '-osd'
      endif
      if opt_spdif
        composed_name += '-spdif'
      endif
      if opt_uac_6ch_24bit
        composed_name += '-6ch24'
      elif opt_uac_6ch
        composed_name += '-6ch'
      endif
      if opt_uac_out
        composed_name += '-uac-out'
      endif
      if opt_nosig == 'hold_stream'
        composed_name += '-hold'
      elif opt_hud
        composed_name += '-hud'
      endif
      if opt_raw > 0
        composed_name += '-raw' + opt_raw.to_string()
      endif
    endif

    variant_specs += {
      composed_name: {
        'target': base['target'],
        'banked': base['banked'],
        's_series': base['s_series'],
        'hdmi_tx': base['hdmi_tx'],
        'ext_codec': base['ext_codec'],
        'pid': base['pid'],
        'cpu_mhz': base['cpu_mhz'],
        'qtab_zigzag': base['qtab_zigzag'],
        'nosig': opt_nosig == 'hold_stream' ? 1 : 0,
        'raw_bypass': opt_raw,
        'spdif': opt_spdif ? 1 : 0,
        'xu': opt_xu ? 1 : 0,
        'osd': opt_osd ? 1 : 0,
        'hud': opt_hud ? 1 : 0,
        'uac_6ch': opt_uac_6ch ? 1 : 0,
        'uac_6ch_24bit': opt_uac_6ch_24bit ? 1 : 0,
        'uac_out': opt_uac_out ? 1 : 0,
        'default_policy': opt_nosig == 'colorbar' and opt_raw == 0 and not opt_spdif and not opt_uac_6ch,
        'base_desc': not opt_uac_6ch,
        'splash': composed_splash,
      },
    }
    selected_variants = [composed_name]
  else
    if get_option('xu') or get_option('osd') or get_option('spdif') or get_option('uac_6ch') or get_option('uac_6ch_24bit') or get_option('uac_out') or composed_splash != '' or get_option('nosig') != 'colorbar' or get_option('raw_bypass') != 0 or get_option('name') != ''
      error('Feature options (-Dxu, -Dosd, -Dsplash, -Dspdif, -Duac_6ch, -Duac_6ch_24bit, -Duac_out, -Dnosig, -Draw_bypass, -Dname) require -Dchip=<ms2130|ms2131|ms2130s|ms2131s>')
    endif
    selected_variants = get_option('presets')
  endif

  fw_install_dir = get_option('datadir') / 'libre213x' / 'firmware'
  fw_src_dir = meson.current_source_dir() / 'firmware'
  fw_inc_dir = fw_src_dir / 'include'
  fw_default_splash = fw_src_dir / 'data' / 'no-signal.png'
  fw_build_dir = meson.current_build_dir()
  fw_exec_py = ['-c', 'import subprocess, sys; raise SystemExit(subprocess.call(sys.argv[1:]))']

  # Stage per-variant .rel/.asm/.lst copies for shared TUs before linking so
  # sdld/sdcc writes isolated <vname>__<stem>.rst files without parallel races
  # and check_static.py / ms213x-test find complete <vname>__ listings.
  fw_link_py = '''
import pathlib, shutil, subprocess, sys
v_prefix = sys.argv[1]
sep = sys.argv.index("--objs")
link_cmd = sys.argv[2:sep]
objs = sys.argv[sep + 1:]
resolved = []
for raw in objs:
    src = pathlib.Path(raw)
    stem = src.stem.split("__", 1)[1] if "__" in src.stem else src.stem
    dst = src.parent / (v_prefix + stem + ".rel")
    if src != dst:
        for ext in (".rel", ".asm", ".lst"):
            s = src.with_suffix(ext)
            if s.is_file():
                shutil.copyfile(s, dst.with_suffix(ext))
    resolved.append(str(dst))
raise SystemExit(subprocess.call(link_cmd + resolved))
'''

  # Per-TU effective macro-dependency keys for safe object deduplication across
  # variants. Every C TU implicitly includes (s_series, banked) and its segment
  # / overlay role in the key; any TU omitted here is compiled per-variant.
  tu_key_fields = {
    'reg_ops':       [],
    'irq':           [],
    'sfr_win':       [],
    'spi':           ['hdmi_tx'],
    'audio_v2':      ['ext_codec'],
    'scaler_v2':     ['xu'],
    'video_v2':      ['xu'],
    'board':         ['cpu_mhz', 'ext_codec'],
    'board_init':    ['cpu_mhz', 'ext_codec'],
    'mjpeg':         ['qtab_zigzag', 'xu'],
    'cfg_nvs':       ['hdmi_tx', 'ext_codec', 'uac_out'],
    'osd':           ['osd'],
    'hud':           ['hud', 'hdmi_tx'],
    'scaler_v3':     ['osd', 'hud', 'xu'],
    'video_v3':      ['hdmi_tx', 'osd', 'hud', 'xu'],
    'testgen':       ['osd', 'hud', 'xu'],
    'testgen_isr':   ['xu', 'uac_6ch', 'uac_6ch_24bit'],
    'hdmi_tx':       ['hdmi_tx', 'ext_codec', 'cpu_mhz'],
    'dwc3':          ['xu', 'uac_out'],
    'dwc3_init':     ['hdmi_tx', 'pid', 'xu', 'osd', 'hud', 'uac_6ch', 'uac_6ch_24bit', 'uac_out'],
    'codec_v2':      ['hdmi_tx', 'ext_codec'],
    'codec_cjc8988': ['hdmi_tx', 'ext_codec', 'xu', 'uac_6ch', 'uac_6ch_24bit', 'uac_out'],
    'audio_v3':      ['cpu_mhz', 'hdmi_tx', 'ext_codec', 'xu', 'uac_6ch', 'uac_6ch_24bit', 'uac_out'],
    'edid':          ['hdmi_tx', 'uac_6ch', 'uac_6ch_24bit'],
    'edid_filter':   ['hdmi_tx', 'xu', 'uac_6ch', 'uac_6ch_24bit'],
    'hid':           ['cpu_mhz', 'ext_codec', 'xu', 'uac_out'],
    'uac':           ['uac_6ch', 'uac_6ch_24bit', 'uac_out'],
    'usb':           ['hdmi_tx', 'pid', 'xu', 'uac_6ch', 'uac_6ch_24bit', 'uac_out'],
    'usb_desc':      ['hdmi_tx', 'pid', 'xu', 'uac_6ch', 'uac_6ch_24bit', 'uac_out'],
    'uvc':           ['hdmi_tx', 'cpu_mhz', 'xu', 'uac_out'],
  }

  # Declare heaviest SDCC TUs first so Ninja schedules critical-path compiles
  # immediately at t=0 rather than tail-stalling on the last variant.
  fw_tu_order = [
    'scaler_v3', 'hdmi_rx', 'edid_filter', 'video_v3', 'dwc3', 'testgen',
    'osd', 'uvc', 'video_v2', 'dwc3_init', 'hdmi_tx', 'scaler_v2',
    'usb', 'cfg', 'hid', 'codec_cjc8988', 'codec_v2', 'sfr_win', 'video_common',
    'audio_common', 'hud', 'edid', 'audio_v2', 'spi', 'mjpeg', 'cfg_nvs',
    'main', 'audio_v3', 'usb_desc', 'testgen_isr', 'uac',
    'reg_ops', 'board', 'board_init', 'irq', 'cfg_blob',
  ]

  variant_plans = {}
  compile_specs = {}
  compile_shared = {}
  keys_by_stem = {}
  crt_owner = {}

  foreach vname : selected_variants
    spec = variant_specs[vname]
    v_banked = spec['banked'] == 1
    v_s_series = spec['s_series'] == 1

    v_cflags = [
      '-mmcs51',
      v_banked ? '--model-huge' : '--model-large',
      '--opt-code-size',
      '--norestartseqatomics',
      '--Werror',
      '-DMS_IS_S_SERIES=' + spec['s_series'].to_string(),
      '-DMS_BANKED=' + spec['banked'].to_string(),
      '-DMS_HAS_HDMI_TX=' + spec['hdmi_tx'].to_string(),
      '-DMS_DEFAULT_PID=' + spec['pid'],
      '-DMS_CPU_MHZ=' + spec['cpu_mhz'],
      '-DMS_MJPEG_QTAB_ZIGZAG=' + spec['qtab_zigzag'].to_string(),
      '-DMS_HAS_EXT_CODEC=' + spec['ext_codec'].to_string(),
      '-DMS_ENABLE_SPDIF_I2S_OUT=' + spec['hdmi_tx'].to_string(),
      '-DMS_ENABLE_UVC_XU=' + spec['xu'].to_string(),
      '-DMS_ENABLE_OSD=' + spec['osd'].to_string(),
      '-DMS_ENABLE_HUD=' + spec.get('hud', 0).to_string(),
      '-DMS_UAC_6CH=' + spec.get('uac_6ch', 0).to_string(),
      '-DMS_UAC_6CH_24BIT=' + spec.get('uac_6ch_24bit', 0).to_string(),
      '-DMS_UAC_OUT=' + spec.get('uac_out', 0).to_string(),
      '-DMS_MJPEG_STOCK_VEHC=0',
      '-DMS_NOSIG_MODE_DEFAULT=' + spec['nosig'].to_string(),
      '-DMS_RAW_BYPASS_DEFAULT=' + spec['raw_bypass'].to_string(),
      '-DMS_SHARPNESS_DEFAULT=0',
      '-DMS_MJPEG_Q_DEFAULT=0',
      '-DMS_EDID_MODE_DEFAULT=0',
      '-DMS_SPDIF_OUT_DEFAULT=' + spec['spdif'].to_string(),
      '-DMS_PU_DEF_BRIGHTNESS=50',
      '-DMS_PU_DEF_CONTRAST=50',
      '-DMS_PU_DEF_HUE=50',
      '-DMS_PU_DEF_SATURATION=50',
      '-I' + fw_inc_dir,
      '-I' + fw_build_dir,
    ]

    crt_stem = v_banked ? 'crt_ms213xs' : 'crt_ms213x'
    if not crt_owner.has_key(crt_stem)
      crt_owner += {crt_stem: vname}
    endif

    isr_srcs = v_s_series ? (fw_isr_srcs + ['testgen_isr']) : fw_isr_srcs
    bank0_srcs = v_s_series ? fw_bank0_v3_srcs : fw_bank0_v2_srcs
    if spec['osd'] == 1
      bank0_srcs += ['osd']
    endif
    if spec.get('hud', 0) == 1
      bank0_srcs += ['hud']
    endif
    if spec['hdmi_tx'] == 1
      bank0_srcs += ['edid_filter']
    endif
    bank1_srcs = v_s_series ? fw_bank1_v3_srcs : fw_bank1_v2_srcs
    if v_s_series and spec['ext_codec'] == 1
      bank1_srcs += ['codec_cjc8988']
    elif not v_s_series and spec['ext_codec'] == 1
      bank1_srcs += ['codec_v2']
    endif
    if spec['hdmi_tx'] == 1
      bank1_srcs += ['hdmi_tx']
    endif

    bank0_flags = v_banked ? ['--codeseg', 'BANK0', '--constseg', 'BANK0_CONST'] : []
    bank1_flags = v_banked ? ['--codeseg', 'BANK1', '--constseg', 'BANK1_CONST'] : []
    bank1_home_const_flags = v_banked ? ['--codeseg', 'BANK1', '--constseg', 'CONST'] : []

    base_srcs = v_s_series ? ['main', 'board', 'reg_ops', 'board_init', 'mjpeg', 'edid'] : ['main', 'board', 'reg_ops']
    tu_groups = [
      ['base', base_srcs, []],
      ['isr', isr_srcs, ['--nooverlay']],
      ['b0', bank0_srcs, bank0_flags],
      ['b1', bank1_srcs, bank1_flags],
    ]
    v_group_keys = {}
    foreach grp : tu_groups
      g_role = grp[0]
      g_stems = grp[1]
      g_flags = grp[2]
      g_keys = []
      foreach stem : g_stems
        # Keep edid.c const data (_fallback_edid) in HOME CONST (< 0x8000) for MSCF pointer.
        tu_role = (g_role == 'b1' and stem == 'edid') ? 'b1h' : g_role
        tu_flags = (tu_role == 'b1h') ? bank1_home_const_flags : g_flags
        if tu_key_fields.has_key(stem)
          ckey = 's' + spec['s_series'].to_string() + 'b' + spec['banked'].to_string() + '_' + tu_role
          foreach kf : tu_key_fields[stem]
            kv = spec.get(kf, 0)
            ckey += f'_@kv@'
          endforeach
          use_shared = true
        else
          ckey = vname
          use_shared = false
        endif
        obj_key = ckey + ':' + stem
        if not compile_specs.has_key(obj_key)
          compile_specs += {obj_key: {
            'stem': stem,
            'ckey': ckey,
            'cflags': v_cflags,
            'extra': tu_flags,
            'owner': vname,
          }}
          compile_shared += {obj_key: use_shared}
          keys_by_stem += {stem: keys_by_stem.get(stem, []) + [obj_key]}
        endif
        g_keys += [obj_key]
      endforeach
      v_group_keys += {g_role: g_keys}
    endforeach

    variant_plans += {vname: {
      'crt_stem': crt_stem,
      'base': v_group_keys['base'],
      'isr': v_group_keys['isr'],
      'b0': v_group_keys['b0'],
      'b1': v_group_keys['b1'],
    }}
  endforeach

  ordered_stems = []
  foreach stem : fw_tu_order
    if keys_by_stem.has_key(stem)
      ordered_stems += [stem]
    endif
  endforeach
  foreach stem, _klist : keys_by_stem
    if stem not in ordered_stems
      ordered_stems += [stem]
    endif
  endforeach

  compiled_objs = {}
  foreach stem : ordered_stems
    src_file = files('firmware/src' / (stem + '.c'))
    foreach obj_key : keys_by_stem[stem]
      cspec = compile_specs[obj_key]
      if compile_shared[obj_key]
        out_pfx = 'shared_' + cspec['ckey'] + '__'
        tgt_name = 'fw-shared-' + cspec['ckey'] + '-' + stem
      else
        out_pfx = cspec['owner'] + '__'
        tgt_name = 'fw-' + cspec['owner'] + '-' + stem
      endif
      obj = custom_target(
        tgt_name,
        input: [src_file] + fw_gen_hdrs,
        output: [out_pfx + stem + '.rel', out_pfx + stem + '.asm'],
        depend_files: fw_headers,
        command: [sdcc] + cspec['cflags'] + cspec['extra'] + ['-c', '-o', '@OUTPUT0@', '@INPUT0@'],
      )
      compiled_objs += {obj_key: obj}
    endforeach
  endforeach

  # Assemble standalone sdas8051 .asm sources and mirror the .asm next to .rel
  # so fw_link_py stages <vname>__<stem>.asm for check_static.py ISR/OSEG audit.
  fw_asm_py = '''
import shutil, subprocess, sys
src, out_rel, out_asm = sys.argv[1], sys.argv[2], sys.argv[3]
rc = subprocess.call(sys.argv[4:] + [out_rel, src])
if rc != 0:
    raise SystemExit(rc)
shutil.copyfile(src, out_asm)
'''

  crt_objs = {}
  foreach crt_stem, owner_v : crt_owner
    crt_rel = custom_target(
      'fw-shared-' + crt_stem,
      input: files('firmware/src/crt' / (crt_stem + '.asm')),
      output: 'shared__' + crt_stem + '.rel',
      command: [sdas8051, '-plosgffw', '@OUTPUT@', '@INPUT@'],
    )
    crt_objs += {crt_stem: crt_rel}
  endforeach

  asm_objs = {}
  if crt_owner.has_key('crt_ms213xs')
    foreach asm_stem : ['testgen_isr_asm', 'testgen_asm']
      asm_obj = custom_target(
        'fw-shared-' + asm_stem,
        input: files('firmware/src' / (asm_stem + '.asm')),
        output: ['shared__' + asm_stem + '.rel', 'shared__' + asm_stem + '.asm'],
        command: [
          py3, '-c', fw_asm_py, '@INPUT@', '@OUTPUT0@', '@OUTPUT1@',
          sdas8051.full_path(), '-plosgffw',
        ],
      )
      asm_objs += {asm_stem: asm_obj[0]}
    endforeach
  endif

  foreach vname : selected_variants
    spec = variant_specs[vname]
    v_banked = spec['banked'] == 1
    v_target = spec['target']
    v_prefix = vname + '__'
    v_plan = variant_plans[vname]

    crt_rel = crt_objs[v_plan['crt_stem']]
    base_keys = v_plan['base']
    base_rels = []
    foreach k : base_keys
      base_rels += [compiled_objs[k][0]]
    endforeach
    main_rel = base_rels[0]
    base_tail_rels = []
    base_idx = 0
    foreach r : base_rels
      if base_idx > 0
        base_tail_rels += [r]
      endif
      base_idx += 1
    endforeach

    isr_rels = []
    foreach k : v_plan['isr']
      isr_rels += [compiled_objs[k][0]]
    endforeach
    if spec['s_series'] == 1
      isr_rels += [asm_objs['testgen_isr_asm']]
    endif
    bank0_rels = []
    foreach k : v_plan['b0']
      bank0_rels += [compiled_objs[k][0]]
    endforeach
    bank1_rels = []
    foreach k : v_plan['b1']
      bank1_rels += [compiled_objs[k][0]]
    endforeach
    if spec['s_series'] == 1
      bank1_rels += [asm_objs['testgen_asm']]
    endif

    if not v_banked
      # Link crt_ms213x.rel first so DPTR-only startup overrides mcs51.lib.
      v_link_target = custom_target(
        'fw-' + vname + '-link',
        input: [crt_rel] + base_rels + bank0_rels + bank1_rels + isr_rels,
        output: [vname + '.ihx', vname + '.map', vname + '.mem'],
        command: [
          py3, '-c', fw_link_py, v_prefix,
          sdcc.full_path(), '-mmcs51', '--model-large',
          '--iram-size', '256',
          '--xram-loc', '0x0000', '--xram-size', '0x1F00',
          '--code-loc', '0x0000', '--code-size', '0xFC00',
          '-Wl-bCOLD_RST=0xFBE9',
          '--norestartseqatomics', '--Werror',
          '-o', '@OUTPUT0@',
          '--objs', '@INPUT@',
        ],
      )
      v_unstamped = custom_target(
        'fw-' + vname + '-raw',
        input: [v_link_target[0]],
        output: vname + '.unstamped.raw',
        command: [sdobjcopy, '-I', 'ihex', '-O', 'binary', '--gap-fill', '0xFF', '@INPUT@', '@OUTPUT@'],
      )
      fw_target = custom_target(
        'fw-' + vname,
        input: [v_unstamped, v_link_target[1]],
        output: [vname + '.bin', vname + '.raw'],
        depend_files: mkimage_py,
        command: [
          py3, '-B', mkimage_path,
          '--map', '@INPUT1@',
          '--code-out', '@OUTPUT1@',
          '@INPUT0@', '@OUTPUT0@',
        ],
        build_by_default: true,
        install: get_option('install_firmware'),
        install_dir: [fw_install_dir, false],
      )
    else
      # main.rel MUST precede crt_ms213xs.rel so __interrupt_vect stays at C:0x0000..0x001D.
      v_link_target = custom_target(
        'fw-' + vname + '-link',
        input: [main_rel, crt_rel] + base_tail_rels + isr_rels + bank0_rels + bank1_rels,
        output: [vname + '.ihx', vname + '.map'],
        command: [
          py3, '-c', fw_link_py, v_prefix,
          sdld.full_path(), '-n', '-muwx', '-i', '@OUTPUT0@',
          '-I', '0x0100', '-X', '0x1f00',
          '-b', 'HOME=0x0000', '-b', 'BANK0=0x08000', '-b', 'BANK1=0x18000',
          '-b', 'XSEG=0x0000', '-b', 'PSEG=0x0000', '-b', 'ISEG=0x0000', '-b', 'BSEG=0x0000',
          '-k', sdcc_lib_huge,
          '-l', 'mcs51', '-l', 'libsdcc', '-l', 'libint', '-l', 'liblong', '-l', 'libfloat',
          '--objs', '@INPUT@',
        ],
      )
      mk_cmd = [py3, '-B', mkimage_path, '--v3', '--map', '@INPUT1@', '--code-out', '@OUTPUT1@']
      mk_dep_files = mkimage_py
      if spec['osd'] == 1
        v_splash = spec.get('splash', '')
        splash_file = v_splash != '' ? v_splash : fw_default_splash
        mk_cmd += ['--osd', splash_file]
        mk_dep_files += [splash_file]
      endif
      mk_cmd += ['@INPUT0@', '@OUTPUT0@']
      fw_target = custom_target(
        'fw-' + vname,
        input: [v_link_target[0], v_link_target[1]],
        output: [vname + '.bin', vname + '.code'],
        depend_files: mk_dep_files,
        command: mk_cmd,
        build_by_default: true,
        install: get_option('install_firmware'),
        install_dir: [fw_install_dir, false],
      )
    endif

    fw_bin_targets += [fw_target[0]]
    v_bin_dep = fw_target

    v_ihx = fw_build_dir / (vname + '.ihx')
    v_map = fw_build_dir / (vname + '.map')
    v_mem = fw_build_dir / (vname + '.mem')
    v_bin = fw_build_dir / (vname + '.bin')

    if not v_banked
      v_raw = fw_build_dir / (vname + '.raw')

      test(
        'fw-static-' + vname,
        py3,
        args: ['-B', check_static_path, '--asm-prefix', v_prefix, v_raw, v_map, v_mem, v_bin],
        depends: [v_link_target, fw_target, v_bin_dep],
        suite: 'firmware',
        timeout: 60,
      )

      if has_emu
        if spec['default_policy'] and spec['base_desc']
          if v_target == 'ms2131'
            test(
              'fw-m1-' + vname,
              py3,
              args: fw_exec_py + [emu_test_arg, 'm1', v_raw, v_ihx, v_map],
              depends: [v_link_target, fw_target] + emu_deps,
              suite: 'firmware',
              timeout: 300,
            )
            test(
              'fw-m2-' + vname,
              py3,
              args: fw_exec_py + [emu_test_arg, 'm2', '--fw-dir', fw_src_dir] + ms213x_test_flags + [v_raw, v_ihx, v_map, v_bin],
              env: ms213x_test_env,
              depends: [v_link_target, fw_target, v_bin_dep] + emu_deps + ms213x_test_deps,
              suite: 'firmware',
              timeout: 300,
            )
            test(
              'fw-m3-' + vname,
              py3,
              args: fw_exec_py + [emu_test_arg, 'm3', '--target', 'ms2131', '--fw-dir', fw_src_dir, v_raw, v_ihx, v_map, v_bin],
              depends: [v_link_target, fw_target, v_bin_dep] + emu_deps,
              suite: 'firmware',
              timeout: 300,
            )
          else
            test(
              'fw-m3-' + vname,
              py3,
              args: fw_exec_py + [emu_test_arg, 'm3', '--target', 'ms2130', '--fw-dir', fw_src_dir, v_raw, v_ihx, v_map, v_bin],
              depends: [v_link_target, fw_target, v_bin_dep] + emu_deps,
              suite: 'firmware',
              timeout: 300,
            )
          endif
        endif

        if spec['default_policy']
          test(
            'fw-m4-' + vname,
            py3,
            args: fw_exec_py + [emu_test_arg, 'm4', '--target', v_target, '--fw-dir', fw_src_dir, v_raw, v_map, v_bin],
            depends: [v_link_target, fw_target, v_bin_dep] + emu_deps,
            suite: 'firmware',
            timeout: 600,
          )
        endif

        test(
          'fw-cfg-' + vname,
          py3,
          args: fw_exec_py + [emu_test_arg, 'cfg', '--target', v_target, v_raw, v_map, v_bin],
          depends: [v_link_target, fw_target, v_bin_dep] + emu_deps,
          suite: 'firmware',
          timeout: 300,
        )

        if vname == 'ms2131'
          test(
            'fw-codec-' + vname,
            py3,
            args: fw_exec_py + [emu_test_arg, 'codec', '--v2', v_raw, v_map, v_bin],
            depends: [v_link_target, fw_target, v_bin_dep] + emu_deps,
            suite: 'firmware',
            timeout: 120,
          )
        endif

        if vname in ['ms2130', 'ms2131']
          test(
            'fw-flash-' + vname,
            py3,
            args: fw_exec_py + [emu_test_arg, 'flash', '--target', v_target, v_raw, v_map, v_bin],
            depends: [v_link_target, fw_target, v_bin_dep] + emu_deps,
            suite: 'firmware',
            timeout: 300,
          )
        endif
      endif
    else
      v_code = fw_build_dir / (vname + '.code')

      test(
        'fw-static-' + vname,
        py3,
        args: ['-B', check_static_path, '--v3', '--asm-prefix', v_prefix, v_code, v_map, v_bin],
        depends: [v_link_target, fw_target, v_bin_dep],
        suite: 'firmware',
        timeout: 60,
      )

      if has_emu
        if spec['default_policy'] and spec['base_desc']
          test(
            'fw-m5-' + vname,
            py3,
            args: fw_exec_py + [emu_test_arg, 'm5', '--target', v_target, '--fw-dir', fw_src_dir] + ms213x_test_flags + [v_code, v_ihx, v_map, v_bin],
            env: ms213x_test_env,
            depends: [v_link_target, fw_target, v_bin_dep] + emu_deps + ms213x_test_deps,
            suite: 'firmware',
            timeout: 600,
          )
        endif

        if spec['default_policy']
          test(
            'fw-m4-' + vname,
            py3,
            args: fw_exec_py + [emu_test_arg, 'm4', '--v3', '--target', v_target, '--fw-dir', fw_src_dir, v_code, v_map, v_bin],
            depends: [v_link_target, fw_target, v_bin_dep] + emu_deps,
            suite: 'firmware',
            timeout: 600,
          )
        endif

        test(
          'fw-cfg-' + vname,
          py3,
          args: fw_exec_py + [emu_test_arg, 'cfg', '--v3', '--target', v_target, v_code, v_map, v_bin],
          depends: [v_link_target, fw_target, v_bin_dep] + emu_deps,
          suite: 'firmware',
          timeout: 300,
        )

        if vname == 'ms2131s'
          test(
            'fw-codec-' + vname,
            py3,
            args: fw_exec_py + [emu_test_arg, 'codec', v_code, v_map, v_bin],
            depends: [v_link_target, fw_target, v_bin_dep] + emu_deps,
            suite: 'firmware',
            timeout: 120,
          )
        endif

        if vname in ['ms2130s', 'ms2131s']
          test(
            'fw-flash-' + vname,
            py3,
            args: fw_exec_py + [emu_test_arg, 'flash', '--v3', '--target', v_target, v_code, v_map, v_bin],
            depends: [v_link_target, fw_target, v_bin_dep] + emu_deps,
            suite: 'firmware',
            timeout: 300,
          )
        endif
      endif
    endif
  endforeach

  stage_py = '''
import os, pathlib, shutil, sys
stamp, dst_dir = pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2])
srcs = [pathlib.Path(p) for p in sys.argv[3:]]
dst_dir.mkdir(parents=True, exist_ok=True)
wanted = {s.name: s for s in srcs}
for old in dst_dir.glob("*.bin"):
    if old.name not in wanted:
        old.unlink()
for name, src in sorted(wanted.items()):
    dst = dst_dir / name
    tmp = dst_dir / f".{name}.tmp.{os.getpid()}"
    shutil.copy2(src, tmp)
    os.replace(tmp, dst)
stamp.write_text(chr(10).join(sorted(wanted)) + chr(10), encoding="utf-8")
'''
  stage_cmd = [py3, '-c', stage_py, '@OUTPUT@', fw_artifacts_dir]
  if fw_bin_targets.length() > 0
    stage_cmd += ['@INPUT@']
  endif
  fw_stage_target = custom_target(
    'firmware-artifacts',
    input: fw_bin_targets,
    output: 'artifacts.stamp',
    command: stage_cmd,
    build_by_default: true,
  )
endif
if install_udev
  udevdir = get_option('udevdir')
  if udevdir == ''
    udev_dep = dependency('udev', required: false)
    if udev_dep.found()
      udevdir = udev_dep.get_variable('udevdir', default_value: 'lib/udev')
    else
      udevdir = 'lib/udev'
    endif
  endif

  install_data(
    'host/udev/71-libre213x.rules',
    install_dir: udevdir / 'rules.d',
  )
endif

test(
  'hw-test-self-test',
  py3,
  args: ['-m', 'ms213x_hwtest', 'self-test'],
  env: {'PYTHONPATH': meson.project_source_root() / 'tests' / 'hw'},
  suite: 'tools',
  timeout: 60,
)

if get_option('host').disabled()
  cargo_summary = 'not required'
elif cargo_found
  cargo_summary = cargo.full_path()
else
  cargo_summary = 'not found'
endif

summary({
  'host': build_host,
  'firmware': build_firmware,
  'cargo': cargo_summary,
  'images': build_firmware ? selected_variants : [],
  'udev': install_udev,
}, section: 'libre213x', bool_yn: true)
