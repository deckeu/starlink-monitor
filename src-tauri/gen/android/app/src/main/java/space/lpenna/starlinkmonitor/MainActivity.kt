package space.lpenna.starlinkmonitor

import android.content.res.Configuration
import android.os.Bundle
import androidx.activity.enableEdgeToEdge

class MainActivity : TauriActivity() {
  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
  }

  // The activity is kept alive on a system light/dark switch (configChanges includes uiMode), so
  // re-apply edge-to-edge: it picks dark status/navigation bar icons on light backgrounds and
  // light icons on dark ones. The web UI follows the switch itself (prefers-color-scheme).
  override fun onConfigurationChanged(newConfig: Configuration) {
    super.onConfigurationChanged(newConfig)
    enableEdgeToEdge()
  }
}
