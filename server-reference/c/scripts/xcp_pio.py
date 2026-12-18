# PlatformIO build hook for the xcp library (referenced from library.json, or
# add `extra_scripts = post:<path>/xcp_pio.py` to platformio.ini).
#
# - makes the linker write <build_dir>/<progname>.map with one line per
#   variable (address + size)
# - after linking, writes <build_dir>/<progname>.sym (`nm -S` data symbols:
#   "address size type name"). With LTO (the AVR Arduino default) variables
#   vanish from the .map but are still in the ELF, so the .sym is the
#   reliable list.
# - after linking, runs `xcp-a2lgen` if it is on PATH to produce
#   <build_dir>/<progname>.a2l
import os
import shutil
import subprocess

from SCons.Script import DefaultEnvironment

env = DefaultEnvironment()

if not env.get("XCP_PIO_HOOKED"):
    env["XCP_PIO_HOOKED"] = True
    map_path = os.path.join("$BUILD_DIR", "${PROGNAME}.map")
    env.Append(
        LINKFLAGS=["-Wl,-Map," + map_path],
        CCFLAGS=["-fdata-sections"],
    )

    def _xcp_sym(env, elf, base):
        cc = env.subst("$CC")
        nm = cc[: -len("gcc")] + "nm" if cc.endswith("gcc") else "nm"
        try:
            out = subprocess.check_output([nm, "-S", "--defined-only", elf], universal_newlines=True)
        except (OSError, subprocess.CalledProcessError) as e:
            print("xcp: could not run %s: %s" % (nm, e))
            return
        with open(base + ".sym", "w") as f:
            for line in out.splitlines():
                parts = line.split()
                if len(parts) == 4 and parts[2] in "bBdDgGsS":
                    f.write(line + "\n")

    def _xcp_a2l(source, target, env):
        elf = str(target[0])
        base = os.path.splitext(elf)[0]
        _xcp_sym(env, elf, base)
        tool = shutil.which("xcp-a2l") or shutil.which("xcp-a2lgen")
        if not tool:
            print("xcp: wrote %s.map and .sym (xcp-a2l not on PATH, no A2L generated)" % base)
            return
        cmd = '"%s" --map "%s.map" --elf "%s" --sym "%s.sym" --out "%s.a2l"' % (tool, base, elf, base, base)
        if env.Execute(cmd):
            print("xcp: xcp-a2lgen failed (build continues)")
        else:
            print("xcp: A2L written to %s.a2l" % base)

    env.AddPostAction(os.path.join("$BUILD_DIR", "${PROGNAME}.elf"), _xcp_a2l)
