#!/usr/bin/env python3
"""Wire generated Tauri Android project for a KuKu Remote edition (`controller`, `agent`, `full`)."""

import os
import pathlib
import re
import shutil
import sys

def resolve_remote_root() -> pathlib.Path:
    here = pathlib.Path(__file__).resolve().parent
    candidate = here.parent
    if (candidate / "src-tauri" / "Cargo.toml").exists():
        return candidate
    alt = candidate / "kuku-remote"
    if (alt / "src-tauri" / "Cargo.toml").exists():
        return alt
    raise SystemExit(f"Could not locate kuku-remote root from {__file__}")


REMOTE_ROOT = resolve_remote_root()
ANDROID_GEN = REMOTE_ROOT / "src-tauri" / "gen" / "android"
APP_BUILD_GRADLE = ANDROID_GEN / "app" / "build.gradle.kts"
PLUGIN_GRADLE = REMOTE_ROOT / "plugins" / "tauri-plugin-kuku-android" / "build.gradle.kts"

FLAVOR_META = {
    "controller": ("com.kukuvm.remote", "KuKu Remote"),
    "agent": ("com.kukuvm.remote.agent", "KuKu Agent"),
    "full": ("com.kukuvm.remote.full", "KuKu Remote Pro"),
}


def write_if_changed(path: pathlib.Path, content: str, encoding: str = "utf-8") -> bool:
    if path.exists() and path.read_text(encoding=encoding) == content:
        return False
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding=encoding)
    return True


def copy_if_changed(src: pathlib.Path, dst: pathlib.Path) -> bool:
    src_bytes = src.read_bytes()
    if dst.exists() and dst.read_bytes() == src_bytes:
        return False
    dst.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(src, dst)
    return True


def patch_settings():
    settings_kts = ANDROID_GEN / "settings.gradle.kts"
    settings_groovy = ANDROID_GEN / "settings.gradle"

    tauri_settings = ANDROID_GEN / "tauri.settings.gradle"
    if not tauri_settings.exists():
        write_if_changed(tauri_settings, "// Tauri plugin projects placeholder\n")

    if settings_kts.exists():
        text = settings_kts.read_text(encoding="utf-8")
        if ":tauri-plugin-kuku-android" not in text:
            snippet = (
                '\ninclude(":tauri-plugin-kuku-android")\n'
                'project(":tauri-plugin-kuku-android").projectDir = file("../../../plugins/tauri-plugin-kuku-android")\n'
            )
            write_if_changed(settings_kts, text + snippet)
    elif settings_groovy.exists():
        text = settings_groovy.read_text(encoding="utf-8")
        if ":tauri-plugin-kuku-android" not in text:
            snippet = (
                "\ninclude ':tauri-plugin-kuku-android'\n"
                "project(':tauri-plugin-kuku-android').projectDir = file('../../../plugins/tauri-plugin-kuku-android')\n"
            )
            write_if_changed(settings_groovy, text + snippet)
    else:
        raise SystemExit(f"No settings.gradle(.kts) found under {ANDROID_GEN}")


def is_store_channel_env() -> bool:
    if os.environ.get("KUKU_STORE_CHANNEL", "").strip().lower() in (
        "1",
        "true",
        "yes",
    ):
        return True
    return os.environ.get("KUKU_BUNDLE_PROFILE", "").strip().lower() == "store"


def is_community_android_build() -> bool:
    if is_unlocked_community_mobile_host():
        return True
    explicit_comm = os.environ.get("KUKU_COMMUNITY_BUILD", "").strip().lower() in (
        "1",
        "true",
        "yes",
    )
    if explicit_comm:
        return True
    explicit_off = os.environ.get("KUKU_OFFICIAL_RELEASE", "").strip().lower() in (
        "1",
        "true",
        "yes",
    )
    if explicit_off:
        return False
    return not (REMOTE_ROOT / "oss-overlay").is_dir()


def is_unlocked_community_mobile_host() -> bool:
    return os.environ.get("KUKU_UNLOCK_COMMUNITY_MOBILE_HOST", "").strip().lower() in (
        "1",
        "true",
        "yes",
    )


def is_cloud_enabled_env() -> bool:
    for key in ("KUKU_ENABLE_CLOUD", "VITE_KUKU_CLOUD"):
        raw = os.environ.get(key)
        if raw is not None and raw.strip() != "":
            return raw.strip().lower() not in ("0", "false", "no", "off")
    return True


def custom_mobile_app_id_prefix() -> str:
    raw = os.environ.get("KUKU_CUSTOM_MOBILE_APP_ID", "").strip()
    if not raw:
        return ""
    lower = raw.lower()
    if lower == "com.kukuvm" or lower.startswith("com.kukuvm."):
        raise SystemExit(
            f"ERROR: KUKU_CUSTOM_MOBILE_APP_ID must not use official prefix 'com.kukuvm' (got '{raw}')"
        )
    if not re.fullmatch(r"[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*){2,}", lower):
        raise SystemExit(
            f"ERROR: KUKU_CUSTOM_MOBILE_APP_ID must be a valid reverse-DNS ID (got '{raw}')"
        )
    return raw


def patch_app_gradle(flavor: str):
    app_id, app_label = FLAVOR_META[flavor]
    unlocked_host = is_unlocked_community_mobile_host()
    custom_prefix = custom_mobile_app_id_prefix()
    if unlocked_host:
        if not custom_prefix:
            raise SystemExit(
                "ERROR: KUKU_UNLOCK_COMMUNITY_MOBILE_HOST=1 requires KUKU_CUSTOM_MOBILE_APP_ID=<your.org.app>"
            )
        suffix = {"controller": "", "agent": ".agent", "full": ".full"}[flavor]
        app_id = f"{custom_prefix}{suffix}"
        app_label = f"{app_label} Custom"
    elif custom_prefix:
        suffix = {"controller": "", "agent": ".agent", "full": ".full"}[flavor]
        app_id = f"{custom_prefix}{suffix}"
        app_label = f"{app_label} OSS"
    elif is_community_android_build():
        app_id = f"{app_id}.oss"
        app_label = f"{app_label} OSS"
    tauri_build = ANDROID_GEN / "app" / "tauri.build.gradle.kts"
    if not tauri_build.exists():
        write_if_changed(tauri_build, "// Tauri build hook placeholder\n")

    text = APP_BUILD_GRADLE.read_text(encoding="utf-8")
    text = re.sub(r"compileSdk\s*=\s*\d+", "compileSdk = 36", text)
    text = re.sub(r"targetSdk\s*=\s*\d+", "targetSdk = 35", text)
    text = re.sub(r"minSdk\s*=\s*\d+", "minSdk = 29", text)
    text = re.sub(r'applicationId\s*=\s*"[^"]+"', f'applicationId = "{app_id}"', text)

    app_ver = "0.1.0.001"
    for v_cand in (REMOTE_ROOT / "VERSION", REMOTE_ROOT.parent / "VERSION"):
        if v_cand.exists():
            app_ver = v_cand.read_text(encoding="utf-8").strip()
            break
    else:
        tauri_conf = REMOTE_ROOT / "src-tauri" / "tauri.conf.json"
        if tauri_conf.exists():
            import json
            raw_v = json.loads(tauri_conf.read_text(encoding="utf-8")).get("version", "0.1.0")
            parts = raw_v.split(".")
            app_ver = f"{raw_v}.{int(parts[2]):03d}" if len(parts) == 3 and parts[2].isdigit() else raw_v
    ver_parts = app_ver.split(".")
    if len(ver_parts) == 4 and all(p.isdigit() for p in ver_parts):
        maj_i, min_i, pat_i, bld_i = (int(x) for x in ver_parts)
        build_seq = ((maj_i * 100 + min_i) * 100 + pat_i) * 10000 + bld_i
    elif len(ver_parts) == 3 and all(p.isdigit() for p in ver_parts):
        maj_i, min_i, pat_i = (int(x) for x in ver_parts)
        raw_seq = os.environ.get("KUKU_STORE_SEQ", "0").strip()
        store_seq = max(0, min(999, int(raw_seq))) if raw_seq.isdigit() else 0
        build_seq = ((maj_i * 100 + min_i) * 100 + pat_i) * 10000 + 9000 + store_seq
    else:
        build_seq = 1000
    text = re.sub(r'versionName\s*=\s*[^\n]+', f'versionName = "{app_ver}"', text)
    text = re.sub(r'versionCode\s*=\s*[^\n]+', f'versionCode = {build_seq}', text)

    if "abiFilters" not in text:
        text = text.replace(
            "defaultConfig {",
            'defaultConfig {\n        ndk {\n            abiFilters += "arm64-v8a"\n        }',
            1,
        )

    if "missingDimensionStrategy" in text:
        text = re.sub(
            r'missingDimensionStrategy\("edition",\s*"[^"]+"\)',
            f'missingDimensionStrategy("edition", "{flavor}")',
            text,
        )
    else:
        text = text.replace(
            "defaultConfig {",
            f'defaultConfig {{\n        missingDimensionStrategy("edition", "{flavor}")',
            1,
        )

    if "useLegacyPackaging" not in text:
        if "    buildFeatures {" in text:
            text = text.replace(
                "    buildFeatures {",
                "    packaging {\n        jniLibs {\n            useLegacyPackaging = true\n        }\n    }\n    buildFeatures {",
                1,
            )
        else:
            text = text.replace(
                "android {",
                "android {\n    packaging {\n        jniLibs {\n            useLegacyPackaging = true\n        }\n    }",
                1,
            )

    if ":tauri-plugin-kuku-android" not in text:
        text = text.replace(
            "dependencies {",
            'dependencies {\n    implementation(project(":tauri-plugin-kuku-android"))',
            1,
        )
    write_if_changed(APP_BUILD_GRADLE, text)

    strings_xml = ANDROID_GEN / "app" / "src" / "main" / "res" / "values" / "strings.xml"
    if strings_xml.exists():
        write_if_changed(
            strings_xml,
            f'<resources>\n'
            f'    <string name="app_name">{app_label}</string>\n'
            f'    <string name="main_activity_title">{app_label}</string>\n'
            f'</resources>\n',
        )


def patch_manifest_deeplink():
    xml_dir = ANDROID_GEN / "app" / "src" / "main" / "res" / "xml"
    xml_dir.mkdir(parents=True, exist_ok=True)
    net_cfg = xml_dir / "network_security_config.xml"
    ota_domain_line = (
        ""
        if is_store_channel_env()
        else (
            '        <domain includeSubdomains="true">kukuota.localhost</domain>\n'
            '        <domain includeSubdomains="true">kukuplugin.localhost</domain>\n'
        )
    )
    write_if_changed(
        net_cfg,
        '<?xml version="1.0" encoding="utf-8"?>\n'
        '<network-security-config>\n'
        '    <base-config cleartextTrafficPermitted="false" />\n'
        '    <domain-config cleartextTrafficPermitted="true">\n'
        '        <domain includeSubdomains="true">127.0.0.1</domain>\n'
        '        <domain includeSubdomains="true">localhost</domain>\n'
        '        <domain includeSubdomains="true">tauri.localhost</domain>\n'
        '        <domain includeSubdomains="true">ipc.localhost</domain>\n'
        f"{ota_domain_line}"
        '    </domain-config>\n'
        '</network-security-config>\n',
    )

    file_paths_cfg = xml_dir / "file_paths.xml"
    write_if_changed(
        file_paths_cfg,
        '<?xml version="1.0" encoding="utf-8"?>\n'
        '<paths xmlns:android="http://schemas.android.com/apk/res/android">\n'
        '    <files-path name="my_app_files" path="." />\n'
        '    <cache-path name="my_cache_images" path="." />\n'
        '    <external-files-path name="my_ext_files" path="." />\n'
        '    <external-path name="my_images" path="." />\n'
        '</paths>\n',
    )

    manifest = ANDROID_GEN / "app" / "src" / "main" / "AndroidManifest.xml"
    if not manifest.exists():
        return
    text = manifest.read_text(encoding="utf-8")
    if "android:networkSecurityConfig" not in text:
        text = text.replace(
            "<application\n",
            '<application\n        android:networkSecurityConfig="@xml/network_security_config"\n',
            1,
        )
    if "android:supportsPictureInPicture" not in text:
        text = text.replace(
            'android:name=".MainActivity"',
            'android:supportsPictureInPicture="true"\n            android:name=".MainActivity"',
            1,
        )
    if 'android:scheme="kukuremote"' not in text:
        intent = (
            '\n            <intent-filter>\n'
            '                <action android:name="android.intent.action.VIEW" />\n'
            '                <category android:name="android.intent.category.DEFAULT" />\n'
            '                <category android:name="android.intent.category.BROWSABLE" />\n'
            '                <data android:scheme="kukuremote" />\n'
            '            </intent-filter>\n'
        )
        if "</activity>" in text:
            text = text.replace("</activity>", intent + "        </activity>", 1)
    write_if_changed(manifest, text)


def patch_plugin_gradle():
    if not PLUGIN_GRADLE.exists():
        return
    text = PLUGIN_GRADLE.read_text(encoding="utf-8")
    if "JvmTarget" not in text and "kotlinOptions" in text:
        text = text.replace(
            '    kotlinOptions {\n        jvmTarget = "17"\n    }',
            "",
        )
        write_if_changed(PLUGIN_GRADLE, text)


def patch_build_task():
    build_src = ANDROID_GEN / "buildSrc"
    if not build_src.exists():
        return
    for bt in build_src.rglob("BuildTask.kt"):
        text = bt.read_text(encoding="utf-8")
        if 'val executable = """node"""' in text:
            write_if_changed(
                bt,
                text.replace('val executable = """node"""', 'val executable = """pnpm"""'),
            )


def resolve_android_default_features(flavor: str) -> str:
    feat_list = [f'"flavor-{flavor}"']
    if is_cloud_enabled_env():
        feat_list.append('"cloud"')
    if is_store_channel_env():
        feat_list.append('"store-channel"')
    if is_unlocked_community_mobile_host():
        feat_list.append('"community-unrestricted-mobile-host"')
    elif is_community_android_build():
        feat_list.append('"community-build"')
    return ", ".join(feat_list)


def patch_cargo_feature(flavor: str):
    cargo_toml = REMOTE_ROOT / "src-tauri" / "Cargo.toml"
    text = cargo_toml.read_text(encoding="utf-8")
    feats = resolve_android_default_features(flavor)
    updated = re.sub(
        r'default\s*=\s*\[[^\]]*\]',
        f"default = [{feats}]",
        text,
        count=1,
    )
    write_if_changed(cargo_toml, updated)


def sync_brand_icons():
    src_android_icons = REMOTE_ROOT / "src-tauri" / "icons" / "android"
    dst_res = ANDROID_GEN / "app" / "src" / "main" / "res"
    if src_android_icons.exists() and dst_res.exists():
        for mipmap_dir in src_android_icons.glob("mipmap-*"):
            target_dir = dst_res / mipmap_dir.name
            target_dir.mkdir(parents=True, exist_ok=True)
            for png in mipmap_dir.glob("*.png"):
                copy_if_changed(png, target_dir / png.name)
    values_dir = dst_res / "values"
    if values_dir.exists():
        for xml_file in values_dir.glob("*.xml"):
            txt = xml_file.read_text(encoding="utf-8")
            if "ic_launcher_background" in txt:
                updated = re.sub(
                    r'(<color\s+name="ic_launcher_background">)\s*#[0-9A-Fa-f]+\s*(</color>)',
                    r"\1#18181B\2",
                    txt,
                )
                write_if_changed(xml_file, updated)


def patch_main_activity():
    main_kt = (
        ANDROID_GEN
        / "app"
        / "src"
        / "main"
        / "java"
        / "com"
        / "kukuvm"
        / "remote"
        / "MainActivity.kt"
    )
    if not main_kt.parent.exists():
        return
    write_if_changed(
        main_kt,
        """package com.kukuvm.remote

import android.content.res.Configuration
import android.os.Bundle
import android.view.KeyEvent
import android.view.MotionEvent
import android.webkit.CookieManager
import android.webkit.WebView
import androidx.activity.OnBackPressedCallback
import androidx.activity.enableEdgeToEdge

class MainActivity : TauriActivity() {
  private var appWebView: WebView? = null

  override val handleBackNavigation: Boolean = false

  override fun onWebViewCreate(webView: WebView) {
    super.onWebViewCreate(webView)
    appWebView = webView
    runCatching {
      CookieManager.getInstance().setAcceptCookie(true)
      CookieManager.getInstance().setAcceptThirdPartyCookies(webView, true)
    }
    KukuHardwareInputBridge.attachWebView(webView)
  }

  override fun dispatchKeyEvent(event: KeyEvent): Boolean {
    if (KukuHardwareInputBridge.onGamepadKeyEvent(event)) {
      return true
    }
    if (KukuHardwareInputBridge.observeKeyEvent(event)) {
      return true
    }
    if (KukuHardwareInputBridge.onActivityKeyEvent(event)) {
      return true
    }
    return super.dispatchKeyEvent(event)
  }

  override fun dispatchTouchEvent(ev: MotionEvent): Boolean {
    if (KukuHardwareInputBridge.observePointerMotion(ev)) {
      return true
    }
    return super.dispatchTouchEvent(ev)
  }

  override fun dispatchGenericMotionEvent(ev: MotionEvent): Boolean {
    if (KukuHardwareInputBridge.onGamepadMotionEvent(ev)) {
      return true
    }
    if (KukuHardwareInputBridge.observePointerMotion(ev)) {
      return true
    }
    return super.dispatchGenericMotionEvent(ev)
  }

  override fun onUserLeaveHint() {
    super.onUserLeaveHint()
    KukuPipBridge.maybeEnterOnUserLeave(this)
  }

  override fun onResume() {
    super.onResume()
    KukuHardwareInputBridge.setActivityFocused(hasWindowFocus())
    KukuWindowInsetsBridge.onActivityResume(this)
  }

  override fun onWindowFocusChanged(hasFocus: Boolean) {
    super.onWindowFocusChanged(hasFocus)
    KukuHardwareInputBridge.setActivityFocused(hasFocus)
    if (hasFocus) {
      KukuWindowInsetsBridge.reapplyImmersiveIfNeeded(this)
    }
  }

  override fun onConfigurationChanged(newConfig: Configuration) {
    super.onConfigurationChanged(newConfig)
    KukuWindowInsetsBridge.reapplyImmersiveIfNeeded(this)
    appWebView?.let { wv ->
      KukuWindowInsetsBridge.refreshInsets(wv)
    }
  }

  override fun onPause() {
    KukuHardwareInputBridge.setActivityFocused(false)
    if (!isInPictureInPictureMode) {
      KukuWindowInsetsBridge.onActivityPause(this)
    }
    super.onPause()
    if (isInPictureInPictureMode) {
      runCatching {
        appWebView?.onResume()
        appWebView?.resumeTimers()
      }
    }
  }

  override fun onPictureInPictureModeChanged(
    isInPictureInPictureMode: Boolean,
    newConfig: Configuration,
  ) {
    super.onPictureInPictureModeChanged(isInPictureInPictureMode, newConfig)
    KukuPipBridge.notifyWebViewPipChanged(appWebView, isInPictureInPictureMode)
  }

  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)

    onBackPressedDispatcher.addCallback(
      this,
      object : OnBackPressedCallback(true) {
        override fun handleOnBackPressed() {
          val wv = appWebView
          if (wv == null) {
            moveTaskToBack(true)
            return
          }
          wv.evaluateJavascript(
            "(typeof window.__kukuHandleAndroidBack === 'function' ? window.__kukuHandleAndroidBack() : 'minimize')"
          ) { rawResult ->
            val normalized = rawResult?.trim()?.trim('"') ?: "minimize"
            if (normalized != "handled") {
              moveTaskToBack(true)
            }
          }
        }
      },
    )
  }
}
""",
        encoding="utf-8",
    )


def patch_wry_camera_permissions():
    gen_dir = (
        ANDROID_GEN
        / "app"
        / "src"
        / "main"
        / "java"
        / "com"
        / "kukuvm"
        / "remote"
        / "generated"
    )
    wry_activity = gen_dir / "WryActivity.kt"
    if wry_activity.exists():
        text = wry_activity.read_text(encoding="utf-8")
        old_line = "val allGranted = isGranted.values.all { it }"
        new_line = "val allGranted = isGranted.isNotEmpty() && isGranted.values.all { it }"
        if old_line in text and new_line not in text:
            write_if_changed(wry_activity, text.replace(old_line, new_line, 1))

    chrome_client = gen_dir / "RustWebChromeClient.kt"
    if chrome_client.exists():
        text = chrome_client.read_text(encoding="utf-8")
        old_block = (
            "      val permissions = permissionList.toTypedArray()\n"
            "      activity.requestPermissions(permissions) { isGranted ->\n"
            "        if (isGranted == true) {\n"
            "          request.grant(resources)\n"
            "        } else {\n"
            "          request.deny()\n"
            "        }\n"
            "      }"
        )
        new_block = (
            "      val permissions = permissionList.toTypedArray()\n"
            "      if (PermissionHelper.hasPermissions(activity, permissions)) {\n"
            "        request.grant(resources)\n"
            "        return\n"
            "      }\n"
            "      activity.requestPermissions(permissions) { isGranted ->\n"
            "        if (isGranted == true && PermissionHelper.hasPermissions(activity, permissions)) {\n"
            "          request.grant(resources)\n"
            "        } else {\n"
            "          request.deny()\n"
            "        }\n"
            "      }"
        )
        if old_block in text:
            write_if_changed(chrome_client, text.replace(old_block, new_block, 1))


def main():
    flavor = (sys.argv[1] if len(sys.argv) > 1 else os.environ.get("KUKU_ANDROID_FLAVOR", "full")).strip()
    if flavor not in FLAVOR_META:
        raise SystemExit(f"Unsupported KUKU_ANDROID_FLAVOR: {flavor}")
    if not ANDROID_GEN.exists():
        raise SystemExit(f"Generated Android project missing at {ANDROID_GEN}")
    patch_settings()
    patch_app_gradle(flavor)
    patch_manifest_deeplink()
    patch_plugin_gradle()
    patch_build_task()
    patch_cargo_feature(flavor)
    sync_brand_icons()
    patch_main_activity()
    patch_wry_camera_permissions()
    resolved_id = f"{FLAVOR_META[flavor][0]}.oss" if is_community_android_build() else FLAVOR_META[flavor][0]
    print(f"Configured Android flavor={flavor} ({resolved_id}) at {ANDROID_GEN}")


if __name__ == "__main__":
    main()
