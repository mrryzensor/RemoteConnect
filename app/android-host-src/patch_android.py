"""Patches the Tauri-generated Android project with native Kotlin host services,
in-app PackageInstaller.Session APK updater, and double-back navigation."""

from pathlib import Path


def main() -> None:
    src_dir = Path("android-host-src")
    android_main = Path("src-tauri/gen/android/app/src/main")
    manifest_path = android_main / "AndroidManifest.xml"
    xml_dir = android_main / "res/xml"
    xml_dir.mkdir(parents=True, exist_ok=True)

    # 1. Copy accessibility config XML & ensure dedicated description in strings.xml
    (xml_dir / "accessibility_service_config.xml").write_text(
        (src_dir / "accessibility_service_config.xml").read_text(encoding="utf-8"),
        encoding="utf-8",
    )
    strings_path = android_main / "res/values/strings.xml"
    if strings_path.exists():
        strings_xml = strings_path.read_text(encoding="utf-8")
        if "accessibility_service_description" not in strings_xml:
            desc_entry = (
                '    <string name="accessibility_service_description">'
                "Permite ejecutar toques, gestos y escritura enviados por ti durante una sesión "
                "remota activa en RemoteConnect. No recopila datos ni se ejecuta en segundo plano "
                "al finalizar la sesión."
                "</string>\n</resources>"
            )
            strings_xml = strings_xml.replace("</resources>", desc_entry, 1)
            strings_path.write_text(strings_xml, encoding="utf-8")

    # 2. Patch AndroidManifest.xml with permissions & services
    manifest = manifest_path.read_text(encoding="utf-8")
    perms = [
        '    <uses-permission android:name="android.permission.ACCESS_NETWORK_STATE" />',
        '    <uses-permission android:name="android.permission.ACCESS_LOCAL_NETWORK" />',
        '    <uses-permission android:name="android.permission.ACCESS_WIFI_STATE" />',
        '    <uses-permission android:name="android.permission.CHANGE_WIFI_MULTICAST_STATE" />',
        '    <uses-permission android:name="android.permission.REQUEST_INSTALL_PACKAGES" />',
        '    <uses-permission android:name="android.permission.FOREGROUND_SERVICE" />',
        '    <uses-permission android:name="android.permission.FOREGROUND_SERVICE_MEDIA_PROJECTION" />',
        '    <uses-permission android:name="android.permission.POST_NOTIFICATIONS" />',
        '    <uses-permission android:name="android.permission.RECORD_AUDIO" />',
        '    <uses-permission android:name="android.permission.MODIFY_AUDIO_SETTINGS" />',
    ]
    to_add = "\n".join(p for p in perms if p.strip() not in manifest)
    if to_add:
        manifest = manifest.replace("<application", f"{to_add}\n    <application", 1)

    services_xml = """
        <service
            android:name=".ScreenCaptureService"
            android:enabled="true"
            android:exported="false"
            android:foregroundServiceType="mediaProjection" />

        <service
            android:name=".RemoteControlAccessibilityService"
            android:exported="true"
            android:label="RemoteConnect Control Remoto"
            android:permission="android.permission.BIND_ACCESSIBILITY_SERVICE">
            <intent-filter>
                <action android:name="android.accessibilityservice.AccessibilityService" />
            </intent-filter>
            <meta-data
                android:name="android.accessibilityservice"
                android:resource="@xml/accessibility_service_config" />
        </service>
    </application>"""

    if "ScreenCaptureService" not in manifest:
        manifest = manifest.replace("</application>", services_xml, 1)

    manifest_path.write_text(manifest, encoding="utf-8")

    # 3. Locate MainActivity.kt package directory
    main_act = next((android_main / "java").rglob("MainActivity.kt"))
    pkg_dir = main_act.parent
    pkg_line = main_act.read_text(encoding="utf-8").splitlines()[0].strip()
    pkg_name = pkg_line.replace("package ", "").strip()

    # 4. Copy Kotlin services with resolved package name
    for kt_name in ("ScreenCaptureService.kt", "RemoteControlAccessibilityService.kt"):
        content = (src_dir / kt_name).read_text(encoding="utf-8")
        content = content.replace("__PACKAGE_NAME__", pkg_name)
        (pkg_dir / kt_name).write_text(content, encoding="utf-8")

    # 5. Write unified MainActivity.kt (AndroidUpdater + AndroidHost + double-back)
    main_kt = f"""{pkg_line}

import android.Manifest
import android.app.Activity
import android.app.AlertDialog
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.ClipboardManager
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageInstaller
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import android.media.audiofx.AcousticEchoCanceler
import android.media.audiofx.NoiseSuppressor
import android.media.projection.MediaProjectionManager
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.MediaStore
import android.provider.Settings
import android.util.Base64
import android.view.inputmethod.InputMethodManager
import android.webkit.JavascriptInterface
import android.webkit.WebView
import android.widget.Toast
import androidx.activity.OnBackPressedCallback
import androidx.appcompat.widget.AppCompatEditText
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import androidx.core.view.ContentInfoCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.net.HttpURLConnection
import java.net.Inet4Address
import java.net.NetworkInterface
import java.net.URL
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.concurrent.thread

class MainActivity : TauriActivity() {{
  companion object {{
    private const val REQ_MEDIA_PROJECTION = 47822
    private const val REQ_RECORD_AUDIO = 47823
  }}

  private data class ActiveRecording(
    val file: File,
    val fileName: String,
    val mimeType: String,
    val out: FileOutputStream
  )

  private var activeWebView: WebView? = null
  private var downloadedApk: File? = null
  private var installReceiverRegistered = false
  private var lastBackPressMs = 0L
  private val activeRecordings = ConcurrentHashMap<String, ActiveRecording>()
  private val voiceMicActive = AtomicBoolean(false)
  private val voiceMicMuted = AtomicBoolean(false)
  private var pendingVoiceStart = false

  private val installAction: String
    get() = applicationContext.packageName + ".INSTALL_UPDATE_RESULT"

  private val installReceiver = object : BroadcastReceiver() {{
    override fun onReceive(context: Context, intent: Intent) {{
      val status = intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE)
      when (status) {{
        PackageInstaller.STATUS_PENDING_USER_ACTION -> {{
          @Suppress("DEPRECATION")
          val confirmIntent = intent.getParcelableExtra<Intent>(Intent.EXTRA_INTENT)
          if (confirmIntent != null) {{
            confirmIntent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            startActivity(confirmIntent)
          }}
        }}
        PackageInstaller.STATUS_SUCCESS -> {{
          evalJs("window.__onAndroidUpdateError && window.__onAndroidUpdateError('Actualización instalada correctamente')")
        }}
        else -> {{
          val msg = intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE) ?: "Error de instalación ($status)"
          val safe = msg.replace("'", "")
          evalJs("window.__onAndroidUpdateError && window.__onAndroidUpdateError('$safe')")
        }}
      }}
    }}
  }}

  override fun onWebViewCreate(webView: WebView) {{
    super.onWebViewCreate(webView)
    activeWebView = webView
    // Android 17 blocks LAN TCP/UDP for apps targeting API 37 until granted.
    // WebView's WebRTC sockets inherit the host application's permission.
    if (Build.VERSION.SDK_INT >= 37 && applicationInfo.targetSdkVersion >= 37) {{
      val localNetworkPermission = "android.permission.ACCESS_LOCAL_NETWORK"
      if (ContextCompat.checkSelfPermission(this, localNetworkPermission) != PackageManager.PERMISSION_GRANTED) {{
        ActivityCompat.requestPermissions(this, arrayOf(localNetworkPermission), 47824)
      }}
    }}
    webView.addJavascriptInterface(AndroidUpdaterBridge(), "AndroidUpdater")
    webView.addJavascriptInterface(AndroidHostBridge(), "AndroidHost")
    webView.addJavascriptInterface(AndroidRecorderBridge(), "AndroidRecorder")
    webView.addJavascriptInterface(AndroidVoiceBridge(), "AndroidVoice")
    webView.addJavascriptInterface(AndroidClipboardBridge(), "AndroidClipboard")
    webView.addJavascriptInterface(AndroidNetworkBridge(), "AndroidNetwork")

    // Notify JS of Android soft keyboard (IME) visibility & exact height in CSS dp
    // so special-keys dock auto-hides and pan bounds pull the bottom desktop above Gboard!
    ViewCompat.setOnApplyWindowInsetsListener(webView) {{ v, insets ->
      val imeVisible = insets.isVisible(WindowInsetsCompat.Type.ime())
      val imePx = insets.getInsets(WindowInsetsCompat.Type.ime()).bottom
      val navPx = insets.getInsets(WindowInsetsCompat.Type.navigationBars()).bottom
      val effectivePx = if (imeVisible) (imePx - navPx).coerceAtLeast(0) else 0
      val density = resources.displayMetrics.density.coerceAtLeast(1f)
      val imeDp = (effectivePx / density).toInt()
      evalJs("window.__onAndroidImeVisible && window.__onAndroidImeVisible($imeVisible, $imeDp)")
      ViewCompat.onApplyWindowInsets(v, insets)
    }}

    // Enable native Gboard / Android rich-content image paste directly into the WebView
    ViewCompat.setOnReceiveContentListener(
      webView,
      arrayOf("image/*", "image/png", "image/jpeg", "image/webp", "image/gif")
    ) {{ _, payload ->
      val split = payload.partition {{ item -> item.uri != null }}
      val uriContent: ContentInfoCompat? = split.first
      val remaining: ContentInfoCompat? = split.second
      if (uriContent != null) {{
        val clip = uriContent.clip
        for (i in 0 until clip.itemCount) {{
          val uri = clip.getItemAt(i).uri ?: continue
          thread(start = true, name = "rc-gboard-paste") {{
            try {{
              val mime = contentResolver.getType(uri) ?: "image/png"
              val ext = when {{
                mime.contains("jpeg") || mime.contains("jpg") -> "jpg"
                mime.contains("webp") -> "webp"
                mime.contains("gif") -> "gif"
                else -> "png"
              }}
              val fileName = "gboard-${{System.currentTimeMillis()}}.$ext"
              val bytes = contentResolver.openInputStream(uri)?.use {{ it.readBytes() }}
              if (bytes != null && bytes.isNotEmpty() && bytes.size <= 15 * 1024 * 1024) {{
                val b64 = Base64.encodeToString(bytes, Base64.NO_WRAP)
                val safeMime = mime.replace("'", "")
                evalJs("window.__onAndroidImagePaste && window.__onAndroidImagePaste('$fileName','$safeMime','$b64')")
              }}
            }} catch (_: Exception) {{
              // ignore unreadable clipboard URI
            }}
          }}
        }}
      }}
      remaining
    }}

    if (!installReceiverRegistered) {{
      val filter = IntentFilter(installAction)
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {{
        registerReceiver(installReceiver, filter, Context.RECEIVER_NOT_EXPORTED)
      }} else {{
        @Suppress("UnspecifiedRegisterReceiverFlag")
        registerReceiver(installReceiver, filter)
      }}
      installReceiverRegistered = true
    }}

    onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {{
      override fun handleOnBackPressed() {{
        val wv = activeWebView
        if (wv == null) {{
          isEnabled = false
          onBackPressedDispatcher.onBackPressed()
          return
        }}
        wv.evaluateJavascript("Boolean(window.__remoteConnectInViewer)") {{ res ->
          if (res == "true") {{
            val now = System.currentTimeMillis()
            if (now - lastBackPressMs <= 1800L) {{
              lastBackPressMs = 0L
              wv.evaluateJavascript("window.__onAndroidDoubleBack && window.__onAndroidDoubleBack()", null)
            }} else {{
              lastBackPressMs = now
              Toast.makeText(
                this@MainActivity,
                "Presiona atrás nuevamente para volver al panel",
                Toast.LENGTH_SHORT
              ).show()
            }}
          }} else {{
            isEnabled = false
            onBackPressedDispatcher.onBackPressed()
            isEnabled = true
          }}
        }}
      }}
    }})
  }}

  @Suppress("DEPRECATION")
  override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {{
    super.onActivityResult(requestCode, resultCode, data)
    if (requestCode == REQ_MEDIA_PROJECTION) {{
      if (resultCode == Activity.RESULT_OK && data != null) {{
        val svcIntent = Intent(this, ScreenCaptureService::class.java).apply {{
          putExtra(ScreenCaptureService.EXTRA_RESULT_CODE, resultCode)
          putExtra(ScreenCaptureService.EXTRA_RESULT_DATA, data)
        }}
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {{
          startForegroundService(svcIntent)
        }} else {{
          startService(svcIntent)
        }}
        Toast.makeText(this, "Pantalla compartida activa (Host Android)", Toast.LENGTH_SHORT).show()
        evalJs("window.__onAndroidHostStatus && window.__onAndroidHostStatus(true)")
      }} else {{
        Toast.makeText(this, "Permiso de captura cancelado", Toast.LENGTH_SHORT).show()
        evalJs("window.__onAndroidHostStatus && window.__onAndroidHostStatus(false)")
      }}
    }}
  }}

  override fun onDestroy() {{
    if (installReceiverRegistered) {{
      try {{ unregisterReceiver(installReceiver) }} catch (_: Exception) {{}}
      installReceiverRegistered = false
    }}
    super.onDestroy()
  }}

  inner class AndroidHostBridge {{
    @JavascriptInterface
    fun requestScreenShare() {{
      runOnUiThread {{
        val mgr = getSystemService(Context.MEDIA_PROJECTION_SERVICE) as MediaProjectionManager
        @Suppress("DEPRECATION")
        startActivityForResult(mgr.createScreenCaptureIntent(), REQ_MEDIA_PROJECTION)
      }}
    }}

    @JavascriptInterface
    fun stopScreenShare() {{
      runOnUiThread {{
        val svcIntent = Intent(this@MainActivity, ScreenCaptureService::class.java).apply {{
          action = ScreenCaptureService.ACTION_STOP
        }}
        startService(svcIntent)
        RemoteControlAccessibilityService.disableIfRunning()
        evalJs("window.__onAndroidHostStatus && window.__onAndroidHostStatus(false)")
      }}
    }}

    @JavascriptInterface
    fun disableAccessibility(): Boolean {{
      val ok = RemoteControlAccessibilityService.disableIfRunning()
      if (ok) {{
        runOnUiThread {{
          Toast.makeText(
            this@MainActivity,
            "Servicio de Accesibilidad desactivado",
            Toast.LENGTH_SHORT
          ).show()
        }}
      }}
      return ok
    }}

    @JavascriptInterface
    fun openAccessibilitySettings() {{
      runOnUiThread {{
        val intent = Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS).apply {{
          addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }}
        startActivity(intent)
        Toast.makeText(
          this@MainActivity,
          "Activa RemoteConnect Control Remoto en Servicios instalados",
          Toast.LENGTH_LONG
        ).show()
      }}
    }}

    @JavascriptInterface
    fun getHostStatusJson(): String {{
      val sharing = ScreenCaptureService.isRunning
      val a11y = RemoteControlAccessibilityService.instance != null
      return "{{\\"screenSharing\\":$sharing,\\"accessibilityEnabled\\":$a11y}}"
    }}

    @JavascriptInterface
    fun setImmersiveMode(enabled: Boolean) {{
      runOnUiThread {{
        try {{
          val controller = WindowCompat.getInsetsController(window, window.decorView)
          controller.systemBarsBehavior =
            WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
          if (enabled) {{
            controller.hide(WindowInsetsCompat.Type.systemBars())
          }} else {{
            controller.show(WindowInsetsCompat.Type.systemBars())
          }}
        }} catch (_: Exception) {{
          // ignore on older devices
        }}
      }}
    }}
  }}

  inner class AndroidNetworkBridge {{
    @JavascriptInterface
    fun getLocalIpv4s(): String {{
      val ips = LinkedHashSet<String>()
      try {{
        val ifaces = NetworkInterface.getNetworkInterfaces()
        while (ifaces != null && ifaces.hasMoreElements()) {{
          val nif = ifaces.nextElement()
          if (!nif.isUp || nif.isLoopback) continue
          val addrs = nif.inetAddresses
          while (addrs.hasMoreElements()) {{
            val addr = addrs.nextElement()
            if (addr is Inet4Address && !addr.isLoopbackAddress && !addr.isLinkLocalAddress) {{
              val host = addr.hostAddress ?: continue
              if (addr.isSiteLocalAddress || host.startsWith("100.")) {{
                ips.add(host)
              }}
            }}
          }}
        }}
      }} catch (_: Exception) {{
        // ignore network enumeration error
      }}
      val jsonItems = ips.joinToString(",") {{ "\\"$it\\"" }}
      return "[$jsonItems]"
    }}
  }}

  inner class AndroidRecorderBridge {{
    @JavascriptInterface
    fun startRecording(fileName: String, mimeType: String): String {{
      return try {{
        val safeName = fileName.replace(Regex("[^a-zA-Z0-9._-]"), "_").ifBlank {{
          "RemoteConnect-recording.webm"
        }}
        val dir = File(cacheDir, "recordings")
        dir.mkdirs()
        val id = UUID.randomUUID().toString()
        val tmpFile = File(dir, "$id-$safeName")
        val out = FileOutputStream(tmpFile)
        val cleanMime = if (mimeType.isBlank()) "video/webm" else mimeType.substringBefore(";")
        activeRecordings[id] = ActiveRecording(tmpFile, safeName, cleanMime, out)
        id
      }} catch (e: Exception) {{
        "ERR:" + (e.message ?: "No se pudo iniciar grabación")
      }}
    }}

    @JavascriptInterface
    fun appendChunk(id: String, base64Chunk: String): Boolean {{
      val rec = activeRecordings[id] ?: return false
      return try {{
        val bytes = Base64.decode(base64Chunk, Base64.DEFAULT)
        synchronized(rec) {{
          rec.out.write(bytes)
        }}
        true
      }} catch (_: Exception) {{
        false
      }}
    }}

    @JavascriptInterface
    fun finishRecording(id: String): String {{
      val rec = activeRecordings.remove(id) ?: return "ERR:Grabación no encontrada"
      return try {{
        synchronized(rec) {{
          rec.out.flush()
          rec.out.close()
        }}
        if (!rec.file.exists() || rec.file.length() == 0L) {{
          rec.file.delete()
          return "ERR:La grabación está vacía"
        }}

        val displayPath: String = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {{
          val values = ContentValues().apply {{
            put(MediaStore.Video.Media.DISPLAY_NAME, rec.fileName)
            put(MediaStore.Video.Media.MIME_TYPE, rec.mimeType)
            put(MediaStore.Video.Media.RELATIVE_PATH, Environment.DIRECTORY_MOVIES + "/RemoteConnect")
            put(MediaStore.Video.Media.IS_PENDING, 1)
          }}
          val resolver = contentResolver
          val uri = resolver.insert(MediaStore.Video.Media.EXTERNAL_CONTENT_URI, values)
            ?: throw IllegalStateException("MediaStore insert falló")
          resolver.openOutputStream(uri)?.use {{ dest ->
            FileInputStream(rec.file).use {{ src ->
              src.copyTo(dest)
            }}
          }} ?: throw IllegalStateException("No se pudo abrir stream de destino")
          values.clear()
          values.put(MediaStore.Video.Media.IS_PENDING, 0)
          resolver.update(uri, values, null, null)
          "Movies/RemoteConnect/${{rec.fileName}}"
        }} else {{
          val moviesDir = File(
            getExternalFilesDir(Environment.DIRECTORY_MOVIES) ?: filesDir,
            "RemoteConnect"
          )
          moviesDir.mkdirs()
          val destFile = File(moviesDir, rec.fileName)
          FileInputStream(rec.file).use {{ src ->
            FileOutputStream(destFile).use {{ dest ->
              src.copyTo(dest)
            }}
          }}
          destFile.absolutePath
        }}

        rec.file.delete()
        runOnUiThread {{
          Toast.makeText(
            this@MainActivity,
            "Grabación guardada en $displayPath",
            Toast.LENGTH_LONG
          ).show()
        }}
        displayPath
      }} catch (e: Exception) {{
        rec.file.delete()
        "ERR:" + (e.message ?: "Error guardando grabación")
      }}
    }}

    @JavascriptInterface
    fun cancelRecording(id: String) {{
      val rec = activeRecordings.remove(id) ?: return
      try {{
        synchronized(rec) {{
          rec.out.close()
        }}
      }} catch (_: Exception) {{
      }}
      rec.file.delete()
    }}
  }}

  private fun startNativeAndroidMicLoop() {{
    if (!voiceMicActive.compareAndSet(false, true)) return
    voiceMicMuted.set(false)
    thread(start = true, name = "rc-android-mic") {{
      var recorder: AudioRecord? = null
      var aec: AcousticEchoCanceler? = null
      var ns: NoiseSuppressor? = null
      val audioMgr = getSystemService(Context.AUDIO_SERVICE) as? android.media.AudioManager
      val prevAudioMode = audioMgr?.mode ?: android.media.AudioManager.MODE_NORMAL
      try {{
        try {{ audioMgr?.mode = android.media.AudioManager.MODE_IN_COMMUNICATION }} catch (_: Exception) {{}}
        val sampleRate = 16000
        val minBuf = AudioRecord.getMinBufferSize(
          sampleRate,
          AudioFormat.CHANNEL_IN_MONO,
          AudioFormat.ENCODING_PCM_16BIT
        ).coerceAtLeast(2560)
        recorder = AudioRecord(
          MediaRecorder.AudioSource.VOICE_COMMUNICATION,
          sampleRate,
          AudioFormat.CHANNEL_IN_MONO,
          AudioFormat.ENCODING_PCM_16BIT,
          minBuf * 2
        )
        if (recorder.state != AudioRecord.STATE_INITIALIZED) {{
          voiceMicActive.set(false)
          return@thread
        }}
        val sessionId = recorder.audioSessionId
        if (AcousticEchoCanceler.isAvailable()) {{
          aec = AcousticEchoCanceler.create(sessionId)?.apply {{ enabled = true }}
        }}
        if (NoiseSuppressor.isAvailable()) {{
          ns = NoiseSuppressor.create(sessionId)?.apply {{ enabled = true }}
        }}
        recorder.startRecording()
        // 40ms @ 16kHz mono i16 = 640 samples = 1280 bytes
        val buf = ByteArray(1280)
        while (voiceMicActive.get()) {{
          val read = recorder.read(buf, 0, buf.size)
          if (read <= 0 || voiceMicMuted.get()) continue
          // Noise gate
          var peak = 0
          var i = 0
          while (i + 1 < read) {{
            val lo = buf[i].toInt() and 0xFF
            val hi = buf[i + 1].toInt()
            val s = (hi shl 8) or lo
            val abs = if (s < 0) -s else s
            if (abs > peak) peak = abs
            i += 2
          }}
          if (peak > 90) {{
            val b64 = Base64.encodeToString(buf, 0, read, Base64.NO_WRAP)
            evalJs("window.__onAndroidMicPcm && window.__onAndroidMicPcm('$b64')")
          }}
        }}
      }} catch (_: Exception) {{
      }} finally {{
        voiceMicActive.set(false)
        try {{ aec?.release() }} catch (_: Exception) {{}}
        try {{ ns?.release() }} catch (_: Exception) {{}}
        try {{ recorder?.stop() }} catch (_: Exception) {{}}
        try {{ recorder?.release() }} catch (_: Exception) {{}}
        try {{ audioMgr?.mode = prevAudioMode }} catch (_: Exception) {{}}
      }}
    }}
  }}

  override fun onRequestPermissionsResult(
    requestCode: Int,
    permissions: Array<out String>,
    grantResults: IntArray
  ) {{
    super.onRequestPermissionsResult(requestCode, permissions, grantResults)
    if (requestCode == REQ_RECORD_AUDIO && pendingVoiceStart) {{
      pendingVoiceStart = false
      if (grantResults.isNotEmpty() && grantResults[0] == PackageManager.PERMISSION_GRANTED) {{
        startNativeAndroidMicLoop()
      }}
    }}
  }}

  inner class AndroidVoiceBridge {{
    @JavascriptInterface
    fun startMic(): Boolean {{
      val granted = ContextCompat.checkSelfPermission(
        this@MainActivity,
        Manifest.permission.RECORD_AUDIO
      ) == PackageManager.PERMISSION_GRANTED
      if (!granted) {{
        pendingVoiceStart = true
        runOnUiThread {{
          ActivityCompat.requestPermissions(
            this@MainActivity,
            arrayOf(Manifest.permission.RECORD_AUDIO),
            REQ_RECORD_AUDIO
          )
        }}
        return false
      }}
      startNativeAndroidMicLoop()
      return true
    }}

    @JavascriptInterface
    fun stopMic() {{
      pendingVoiceStart = false
      voiceMicActive.set(false)
      voiceMicMuted.set(false)
    }}

    @JavascriptInterface
    fun setMuted(muted: Boolean) {{
      voiceMicMuted.set(muted)
    }}
  }}

  private fun sendClipboardImageUri(uri: Uri) {{
    thread(start = true, name = "rc-gboard-paste") {{
      try {{
        // Decode via BitmapFactory, cap resolution to 1920px, and encode as 100% standard PNG
        var bmp: Bitmap? = contentResolver.openInputStream(uri)?.use {{ input ->
          BitmapFactory.decodeStream(input)
        }}
        val imgBytes: ByteArray? = if (bmp != null) {{
          val maxDim = maxOf(bmp.width, bmp.height)
          if (maxDim > 1920) {{
            val scale = 1920f / maxDim.toFloat()
            val scaled = Bitmap.createScaledBitmap(
              bmp,
              (bmp.width * scale).toInt().coerceAtLeast(1),
              (bmp.height * scale).toInt().coerceAtLeast(1),
              true
            )
            if (scaled != bmp) bmp.recycle()
            bmp = scaled
          }}
          val baos = ByteArrayOutputStream()
          bmp.compress(Bitmap.CompressFormat.PNG, 100, baos)
          bmp.recycle()
          baos.toByteArray()
        }} else {{
          contentResolver.openInputStream(uri)?.use {{ it.readBytes() }}
        }}
        val fileName = "gboard-${{System.currentTimeMillis()}}.png"
        if (imgBytes != null && imgBytes.isNotEmpty() && imgBytes.size <= 15 * 1024 * 1024) {{
          val b64 = Base64.encodeToString(imgBytes, Base64.NO_WRAP)
          evalJs("window.__onAndroidImagePaste && window.__onAndroidImagePaste('$fileName','image/png','$b64')")
        }} else {{
          runOnUiThread {{
            Toast.makeText(this@MainActivity, "Imagen vacía o demasiado grande", Toast.LENGTH_SHORT).show()
          }}
        }}
      }} catch (_: Exception) {{
        runOnUiThread {{
          Toast.makeText(this@MainActivity, "No se pudo leer la imagen", Toast.LENGTH_SHORT).show()
        }}
      }}
    }}
  }}

  inner class AndroidClipboardBridge {{
    @JavascriptInterface
    fun openGboardImagePaste() {{
      runOnUiThread {{
        var dialog: AlertDialog? = null
        val editText = AppCompatEditText(this@MainActivity).apply {{
          hint = "Toca una imagen en tu teclado Gboard..."
          setPadding(36, 28, 36, 28)
        }}

        // AppCompatEditText natively advertises image/* to Gboard via OnReceiveContentListener!
        ViewCompat.setOnReceiveContentListener(
          editText,
          arrayOf("image/*", "image/png", "image/jpeg", "image/webp", "image/gif")
        ) {{ _, payload ->
          val split = payload.partition {{ item -> item.uri != null }}
          val uriContent: ContentInfoCompat? = split.first
          if (uriContent != null) {{
            val clip = uriContent.clip
            for (i in 0 until clip.itemCount) {{
              val uri = clip.getItemAt(i).uri ?: continue
              sendClipboardImageUri(uri)
            }}
            dialog?.dismiss()
          }}
          split.second
        }}

        val builder = AlertDialog.Builder(this@MainActivity)
          .setTitle("Pegar imagen en PC remota")
          .setView(editText)
          .setNegativeButton("Cerrar", null)

        // If Android's system clipboard already holds an image URI, offer 1-tap paste too
        val cm = getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
        val clipUri = cm?.primaryClip?.let {{ c ->
          if (c.itemCount > 0) c.getItemAt(0).uri else null
        }}
        if (clipUri != null) {{
          builder.setPositiveButton("Pegar última imagen") {{ _, _ ->
            sendClipboardImageUri(clipUri)
          }}
        }}

        dialog = builder.create()
        dialog.setOnShowListener {{
          editText.requestFocus()
          val imm = getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager
          imm?.showSoftInput(editText, InputMethodManager.SHOW_IMPLICIT)
        }}
        dialog.show()
      }}
    }}
  }}

  inner class AndroidUpdaterBridge {{
    @JavascriptInterface
    fun downloadApk(urlStr: String) {{
      thread(start = true) {{
        try {{
          var currentUrl = urlStr
          var conn: HttpURLConnection? = null
          for (i in 0..5) {{
            conn = (URL(currentUrl).openConnection() as HttpURLConnection).apply {{
              instanceFollowRedirects = false
              connectTimeout = 15000
              readTimeout = 30000
              setRequestProperty("User-Agent", "RemoteConnect-Android")
            }}
            val code = conn.responseCode
            if (code in 300..399) {{
              val loc = conn.getHeaderField("Location") ?: break
              currentUrl = URL(URL(currentUrl), loc).toString()
              conn.disconnect()
            }} else {{
              break
            }}
          }}
          if (conn == null || conn.responseCode !in 200..299) {{
            val status = conn?.responseCode ?: -1
            evalJs("window.__onAndroidUpdateError && window.__onAndroidUpdateError('HTTP $status al descargar APK')")
            return@thread
          }}
          val total = conn.contentLengthLong
          val outFile = File(cacheDir, "RemoteConnect-update.apk")
          conn.inputStream.use {{ input ->
            FileOutputStream(outFile).use {{ output ->
              val buf = ByteArray(16384)
              var copied = 0L
              var lastPct = -1
              while (true) {{
                val n = input.read(buf)
                if (n <= 0) break
                output.write(buf, 0, n)
                copied += n
                if (total > 0) {{
                  val pct = ((copied * 100) / total).toInt().coerceIn(0, 100)
                  if (pct != lastPct) {{
                    lastPct = pct
                    evalJs("window.__onAndroidUpdateProgress && window.__onAndroidUpdateProgress($pct)")
                  }}
                }}
              }}
            }}
          }}
          conn.disconnect()
          if (outFile.length() < 100_000) {{
            evalJs("window.__onAndroidUpdateError && window.__onAndroidUpdateError('Descarga incompleta del APK')")
            return@thread
          }}
          downloadedApk = outFile
          evalJs("window.__onAndroidUpdateReady && window.__onAndroidUpdateReady()")
        }} catch (e: Exception) {{
          val safe = (e.message ?: "Error de red").replace("'", "")
          evalJs("window.__onAndroidUpdateError && window.__onAndroidUpdateError('$safe')")
        }}
      }}
    }}

    @JavascriptInterface
    fun installApk() {{
      val file = downloadedApk ?: File(cacheDir, "RemoteConnect-update.apk")
      if (!file.exists() || file.length() < 100_000) {{
        evalJs("window.__onAndroidUpdateError && window.__onAndroidUpdateError('Archivo APK no encontrado o incompleto')")
        return
      }}
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && !packageManager.canRequestPackageInstalls()) {{
        runOnUiThread {{
          val settingsIntent = Intent(
            Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
            Uri.parse("package:" + applicationContext.packageName)
          ).apply {{
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
          }}
          startActivity(settingsIntent)
        }}
        evalJs("window.__onAndroidUpdateError && window.__onAndroidUpdateError('Activa Permitir desde esta fuente y vuelve a pulsar Instalar APK ahora')")
        return
      }}
      thread(start = true) {{
        try {{
          val installer = packageManager.packageInstaller
          val params = PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL)
          params.setAppPackageName(applicationContext.packageName)
          val sessionId = installer.createSession(params)
          installer.openSession(sessionId).use {{ session ->
            session.openWrite("RemoteConnect-update.apk", 0, file.length()).use {{ out ->
              FileInputStream(file).use {{ input ->
                input.copyTo(out)
              }}
              session.fsync(out)
            }}
            val callbackIntent = Intent(installAction).apply {{
              setPackage(applicationContext.packageName)
            }}
            val flags = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {{
              PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_MUTABLE
            }} else {{
              PendingIntent.FLAG_UPDATE_CURRENT
            }}
            val pendingIntent = PendingIntent.getBroadcast(
              this@MainActivity,
              sessionId,
              callbackIntent,
              flags
            )
            session.commit(pendingIntent.intentSender)
          }}
        }} catch (e: Exception) {{
          val safe = (e.message ?: "Error al iniciar PackageInstaller").replace("'", "")
          evalJs("window.__onAndroidUpdateError && window.__onAndroidUpdateError('$safe')")
        }}
      }}
    }}
  }}

  private fun evalJs(script: String) {{
    runOnUiThread {{
      activeWebView?.evaluateJavascript(script, null)
    }}
  }}
}}
"""
    main_act.write_text(main_kt, encoding="utf-8")
    print(f"Patched Android project cleanly for package {pkg_name}")


if __name__ == "__main__":
    main()
