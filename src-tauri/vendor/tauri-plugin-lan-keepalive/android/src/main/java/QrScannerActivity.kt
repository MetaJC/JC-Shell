package app.tauri.lankeepalive

import android.Manifest
import android.app.Activity
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Color
import android.os.Bundle
import android.view.Gravity
import android.widget.Button
import android.widget.FrameLayout
import android.widget.TextView
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.camera.core.CameraSelector
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.Preview
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.view.PreviewView
import androidx.core.content.ContextCompat
import com.google.mlkit.vision.barcode.BarcodeScannerOptions
import com.google.mlkit.vision.barcode.BarcodeScanning
import com.google.mlkit.vision.barcode.common.Barcode
import com.google.mlkit.vision.common.InputImage
import java.util.concurrent.Executors

class QrScannerActivity : AppCompatActivity() {
    companion object {
        const val CONTENT = "content"
        const val ERROR = "error"
    }

    private val analyzer = Executors.newSingleThreadExecutor()
    private val decoder = BarcodeScanning.getClient(
        BarcodeScannerOptions.Builder().setBarcodeFormats(Barcode.FORMAT_QR_CODE).build()
    )
    private lateinit var previewView: PreviewView
    private lateinit var hint: TextView
    private var provider: ProcessCameraProvider? = null
    private val uiExecutor by lazy { ContextCompat.getMainExecutor(this) }
    private val startupTimeout = Runnable { fail("相机预览未启动，请重试") }
    private val requestCamera = registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        if (granted) startCamera() else fail("permission")
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        previewView = PreviewView(this).apply {
            implementationMode = PreviewView.ImplementationMode.COMPATIBLE
        }
        hint = TextView(this).apply {
            text = "正在打开相机…"
            setTextColor(Color.WHITE)
            gravity = Gravity.CENTER
            setBackgroundColor(0xAA000000.toInt())
        }
        val cancel = Button(this).apply {
            text = "取消"
            setOnClickListener { finish() }
        }
        setContentView(FrameLayout(this).apply {
            setBackgroundColor(0xFF0D121A.toInt())
            addView(previewView, FrameLayout.LayoutParams(-1, -1))
            // 取景框 + 扫描线：盖在相机画面上，给用户明确的「往这儿扫」的引导
            addView(QrScanOverlay(this@QrScannerActivity), FrameLayout.LayoutParams(-1, -1))
            addView(hint, FrameLayout.LayoutParams(-1, dp(56), Gravity.TOP))
            addView(cancel, FrameLayout.LayoutParams(-2, -2, Gravity.BOTTOM or Gravity.CENTER_HORIZONTAL).apply {
                bottomMargin = dp(32)
            })
        })

        previewView.previewStreamState.observe(this) { state ->
            if (state == PreviewView.StreamState.STREAMING) {
                previewView.removeCallbacks(startupTimeout)
                hint.text = "将登录二维码对准相机"
            }
        }
        if (ContextCompat.checkSelfPermission(this, Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) {
            startCamera()
        } else if (savedInstanceState == null) {
            val prefs = getSharedPreferences("jc_camera_perm", MODE_PRIVATE)
            if (prefs.getBoolean("asked", false) && !shouldShowRequestPermissionRationale(Manifest.permission.CAMERA)) {
                fail("permission")
            } else {
                prefs.edit().putBoolean("asked", true).apply()
                requestCamera.launch(Manifest.permission.CAMERA)
            }
        }
    }

    @androidx.annotation.OptIn(androidx.camera.core.ExperimentalGetImage::class)
    private fun startCamera() {
        previewView.postDelayed(startupTimeout, 10_000)
        val future = ProcessCameraProvider.getInstance(this)
        future.addListener({
            if (isFinishing || isDestroyed) return@addListener
            try {
                val cameraProvider = future.get()
                provider = cameraProvider
                val preview = Preview.Builder().build()
                preview.setSurfaceProvider(previewView.surfaceProvider)
                val analysis = ImageAnalysis.Builder()
                    .setBackpressureStrategy(ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST)
                    .build()
                analysis.setAnalyzer(analyzer) { frame ->
                    val image = frame.image
                    if (image == null) {
                        frame.close()
                    } else {
                        try {
                            decoder.process(InputImage.fromMediaImage(image, frame.imageInfo.rotationDegrees))
                                .addOnCompleteListener(uiExecutor) { result ->
                                    frame.close()
                                    if (isFinishing || isDestroyed) return@addOnCompleteListener
                                    if (!result.isSuccessful) {
                                        fail("二维码识别失败，请重试")
                                        return@addOnCompleteListener
                                    }
                                    val content = result.result.firstNotNullOfOrNull { it.rawValue }
                                    if (!content.isNullOrBlank()) {
                                        setResult(Activity.RESULT_OK, Intent().putExtra(CONTENT, content))
                                        finish()
                                    }
                                }
                        } catch (error: Exception) {
                            frame.close()
                            uiExecutor.execute { fail("二维码识别失败，请重试") }
                        }
                    }
                }
                val camera = cameraProvider.bindToLifecycle(this, CameraSelector.DEFAULT_BACK_CAMERA, preview, analysis)
                camera.cameraInfo.cameraState.observe(this) { state ->
                    if (state.error != null) fail("相机不可用，请重试")
                }
            } catch (error: Exception) {
                android.util.Log.w("JCShell", "Unable to start QR camera", error)
                fail("无法打开相机，请重试")
            }
        }, uiExecutor)
    }

    private fun fail(message: String) {
        if (isFinishing || isDestroyed) return
        setResult(Activity.RESULT_FIRST_USER, Intent().putExtra(ERROR, message))
        finish()
    }

    private fun dp(value: Int) = (value * resources.displayMetrics.density).toInt()

    override fun onDestroy() {
        previewView.removeCallbacks(startupTimeout)
        provider?.unbindAll()
        decoder.close()
        analyzer.shutdown()
        super.onDestroy()
    }
}
