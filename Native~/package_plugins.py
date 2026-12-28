#!/usr/bin/env python3
"""Lay out the native libraries under Runtime/Plugins with Unity import settings.

    python3 package_plugins.py --core DIR --brainflow-tar compiled_libs.tar \
        [--brainflow-aar brainflow-android.aar] [--strip llvm-strip] --out ../Runtime/Plugins

DIR holds the Rust core built for each platform:
    windows-x86_64/biosignals_core.dll
    macos/libbiosignals_core.dylib          (universal: x86_64 + arm64)
    linux-x86_64/libbiosignals_core.so
    android-arm64/libbiosignals_core.so
Platforms missing from DIR are skipped.

Each library gets a .meta file so Unity only loads it on its own platform; the
same file name (libBoardController.so) exists for both Linux and Android.
"""

import argparse
import hashlib
import io
import shutil
import subprocess
import sys
import tarfile
import zipfile
from pathlib import Path

PACKAGE = "com.biosignals.brainflow-unity"

# BrainFlow libraries BoardController needs at runtime. It loads the per-board
# ones on demand, by name, from its own folder. DataHandler, MLModule and
# onnxruntime are for BrainFlow's own filtering and ML, which the core doesn't use.
WINDOWS = ["BoardController.dll", "BrainBitLib.dll", "BrainFlowBluetooth.dll", "GanglionLib.dll", "MuseLib.dll",
           "SynchroniLib.dll", "simpleble-c.dll", "neurosdk-x64.dll", "eego-SDK.dll", "gForceSDKWrapper.dll",
           "gforce64.dll", "sensor.dll", "Unicorn.dll"]
MACOS = ["libBoardController.dylib", "libBrainBitLib.dylib", "libBrainFlowBluetooth.dylib", "libGanglionLib.dylib",
         "libMuseLib.dylib", "libSynchroniLib.dylib", "libsimpleble-c.dylib", "libneurosdk-shared.dylib"]
LINUX = ["libBoardController.so", "libBrainBitLib.so", "libBrainFlowBluetooth.so", "libGanglionLib.so",
         "libMuseLib.so", "libSynchroniLib_x64.so", "libsimpleble-c.so", "libeego-SDK.so",
         "libunicorn.so"]
ANDROID = ["libBoardController.so", "libsimpleble-c.so"]

PLATFORMS = {
    # folder: (core subdir, core file, editor OS, editor CPU, standalone target, standalone CPU, android CPU)
    "Windows/x86_64": ("windows-x86_64", "biosignals_core.dll", "Windows", "x86_64", "Win64", "x86_64", None),
    "macOS": ("macos", "libbiosignals_core.dylib", "OSX", "AnyCPU", "OSXUniversal", "AnyCPU", None),
    "Linux/x86_64": ("linux-x86_64", "libbiosignals_core.so", "Linux", "x86_64", "Linux64", "x86_64", None),
    "Android/arm64-v8a": ("android-arm64", "libbiosignals_core.so", None, None, None, None, "ARM64"),
}

STANDALONE = ["Win", "Win64", "OSXUniversal", "Linux64"]


def guid(rel: str) -> str:
    return hashlib.md5(f"{PACKAGE}/{rel}".encode()).hexdigest()


def plugin_meta(rel: str, editor_os, editor_cpu, standalone, standalone_cpu, android_cpu) -> str:
    exclude = {
        "Android": android_cpu is None,
        "Editor": editor_os is None,
        "Linux64": standalone != "Linux64",
        "OSXUniversal": standalone != "OSXUniversal",
        "Win": True,
        "Win64": standalone != "Win64",
        "iOS": True,
    }
    out = [
        "fileFormatVersion: 2",
        f"guid: {guid(rel)}",
        "PluginImporter:",
        "  externalObjects: {}",
        "  serializedVersion: 2",
        "  iconMap: {}",
        "  executionOrder: {}",
        "  defineConstraints: []",
        "  isPreloaded: 0",
        "  isOverridable: 1",
        "  isExplicitlyReferenced: 0",
        "  validateReferences: 1",
        "  platformData:",
        "  - first:",
        "      : Any",
        "    second:",
        "      enabled: 0",
        "      settings:",
    ]
    out += [f"        Exclude {k}: {int(v)}" for k, v in sorted(exclude.items())]

    def entry(first, enabled, settings):
        out.extend(["  - first:", f"      {first}", "    second:", f"      enabled: {int(enabled)}", "      settings:"])
        out.extend(f"        {k}: {v}" for k, v in settings.items())

    if editor_os:
        entry("Editor: Editor", True, {"CPU": editor_cpu, "DefaultValueInitialized": "true", "OS": editor_os})
    else:
        entry("Editor: Editor", False, {"CPU": "AnyCPU", "DefaultValueInitialized": "true", "OS": "AnyOS"})
    for target in STANDALONE:
        on = target == standalone
        entry(f"Standalone: {target}", on, {"CPU": standalone_cpu if on else "None"})
    entry("Android: Android", android_cpu is not None, {"CPU": android_cpu or "ARMv7"})
    out += ["  userData: ", "  assetBundleName: ", "  assetBundleVariant: ", ""]
    return "\n".join(out)


def folder_meta(rel: str) -> str:
    return (f"fileFormatVersion: 2\nguid: {guid(rel)}\nfolderAsset: yes\nDefaultImporter:\n  externalObjects: {{}}\n"
            "  userData: \n  assetBundleName: \n  assetBundleVariant: \n")


def write_folder_metas(out: Path, plugins_rel: str):
    """Meta files for Plugins and every folder below it."""
    for d in sorted([out] + [p for p in out.rglob("*") if p.is_dir()]):
        rel = plugins_rel if d == out else f"{plugins_rel}/{d.relative_to(out).as_posix()}"
        d.with_name(d.name + ".meta").write_text(folder_meta(rel))


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--core", type=Path, required=True)
    ap.add_argument("--brainflow-tar", type=Path, required=True)
    ap.add_argument("--brainflow-aar", type=Path)
    ap.add_argument("--strip", help="llvm-strip, to shrink BrainFlow's Android libraries")
    ap.add_argument("--out", type=Path, required=True, help="Runtime/Plugins of the package")
    args = ap.parse_args()

    out: Path = args.out
    plugins_rel = "Runtime/Plugins"
    if out.exists():
        shutil.rmtree(out)
    out.mkdir(parents=True)

    tar = tarfile.open(args.brainflow_tar)
    tar_names = {Path(m.name).name: m for m in tar.getmembers() if m.isfile()}
    aar = zipfile.ZipFile(args.brainflow_aar) if args.brainflow_aar else None

    def brainflow_files(folder):
        if folder.startswith("Android"):
            if aar is None:
                return None
            return {n: aar.read(f"jni/arm64-v8a/{n}") for n in ANDROID}
        wanted = {"Windows": WINDOWS, "macOS": MACOS, "Linux": LINUX}[folder.split("/")[0]]
        missing = [n for n in wanted if n not in tar_names]
        if missing:
            sys.exit(f"{args.brainflow_tar} is missing {missing}")
        return {n: tar.extractfile(tar_names[n]).read() for n in wanted}

    packaged = []
    for folder, (subdir, core_name, eos, ecpu, sa, sacpu, acpu) in PLATFORMS.items():
        core = args.core / subdir / core_name
        if not core.exists():
            print(f"skip {folder}: no {core}")
            continue
        files = brainflow_files(folder)
        if files is None:
            print(f"skip {folder}: no BrainFlow .aar given")
            continue
        dest = out / folder
        dest.mkdir(parents=True)
        files[core_name] = core.read_bytes()
        for name, data in sorted(files.items()):
            path = dest / name
            path.write_bytes(data)
            if folder.startswith("Android") and args.strip:
                subprocess.run([args.strip, "--strip-unneeded", str(path)], check=True)
            rel = f"{plugins_rel}/{folder}/{name}"
            Path(str(path) + ".meta").write_text(plugin_meta(rel, eos, ecpu, sa, sacpu, acpu))
        size = sum(p.stat().st_size for p in dest.iterdir() if p.suffix != ".meta")
        packaged.append(folder)
        print(f"{folder}: {len(files)} libraries, {size / 1048576:.1f} MB")

    if not packaged:
        sys.exit("nothing packaged")
    write_folder_metas(out, plugins_rel)


if __name__ == "__main__":
    main()
