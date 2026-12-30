// Standalone Linux WebKitGTK auxiliary surface process for Kettu (plugin marketplace views,
// HTML GenUI cards, and interactive/captured Artifacts).
//
// Build (owned by native/desktop/web-surface/build.mjs):
//   cc -O2 -std=gnu11 -Wall linux.c $(pkg-config --cflags --libs webkit2gtk-4.1) -o <out>
//
// Protocol invariants:
// - stdout is written exclusively through kettu_write().
// - Never log titles, HTML documents, bootstrap scripts, URLs, or JS messages.
// - Ephemeral WebKitWebContext, dead loopback proxy, DFA WebKitUserContentFilter offline
//   firewall, strict navigation/response allowlist (about:blank, about:srcdoc, data:, blob:),
//   all-frame lockdown script (stripping window.webkit from subframes), and main-frame-only
//   bootstrap + message bridge.

#include <cairo.h>
#include <gdk-pixbuf/gdk-pixbuf.h>
#include <glib-unix.h>
#include <glib/gstdio.h>
#include <gtk/gtk.h>
#include <webkit2/webkit2.h>

#include <signal.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include "surface.h"

enum {
  KETTU_FRAME_MESSAGE = 1,
  KETTU_FRAME_READY = 2,
  KETTU_FRAME_ERROR = 3,
  KETTU_FRAME_PNG = 4,
  KETTU_FRAME_CLOSED = 5,
};

enum {
  KETTU_CMD_EOF = 0,
  KETTU_CMD_FOCUS = 1,
  KETTU_CMD_EVAL = 2,
  KETTU_CMD_RELOAD = 3,
};

static const uint32_t KETTU_DEFAULT_WIDTH = 1120;
static const uint32_t KETTU_DEFAULT_HEIGHT = 760;
static const uint32_t KETTU_MIN_WIDTH = 480;
static const uint32_t KETTU_MIN_HEIGHT = 340;
static const uint32_t KETTU_MAX_WINDOW_DIM = 4096;
static const uint32_t KETTU_CAPTURE_MIN_DIM = 120;
static const uint32_t KETTU_CAPTURE_MAX_WIDTH = 1600;
static const uint32_t KETTU_CAPTURE_MAX_HEIGHT = 2400;

static const size_t KETTU_MAX_DOCUMENT_BYTES = 12U * 1024U * 1024U;
static const size_t KETTU_MAX_WEB_MESSAGE_BYTES = 2U * 1024U * 1024U;
static const size_t KETTU_MAX_CAPTURE_PNG_BYTES = 6U * 1024U * 1024U;
static const guint KETTU_MAX_QUEUED_EVALS = 128;

static const guint KETTU_CAPTURE_TOTAL_TIMEOUT_MS = 12000;
static const gint64 KETTU_CAPTURE_READY_MAX_WAIT_US = 5000000;
static const guint KETTU_CAPTURE_POLL_INTERVAL_MS = 50;
static const guint KETTU_CAPTURE_PAINT_SETTLE_MS = 150;

static const char *const KETTU_ERR_UNAVAILABLE = "agent_unavailable";
static const char *const KETTU_ERR_FAILED = "request_failed";

// WebKit DFA content filter rules: block all URLs except data:, blob:, about:blank, about:srcdoc.
// Avoids lookahead and alternation so WebKitGTK's DFA compiler accepts it on every 4.1 release.
static const char KETTU_OFFLINE_CONTENT_RULES[] =
    "["
    "{\"trigger\":{\"url-filter\":\".*\"},\"action\":{\"type\":\"block\"}},"
    "{\"trigger\":{\"url-filter\":\"^data:\"},\"action\":{\"type\":\"ignore-previous-rules\"}},"
    "{\"trigger\":{\"url-filter\":\"^blob:\"},\"action\":{\"type\":\"ignore-previous-rules\"}},"
    "{\"trigger\":{\"url-filter\":\"^about:blank$\"},\"action\":{\"type\":\"ignore-previous-rules\"}},"
    "{\"trigger\":{\"url-filter\":\"^about:blank#\"},\"action\":{\"type\":\"ignore-previous-rules\"}},"
    "{\"trigger\":{\"url-filter\":\"^about:srcdoc$\"},\"action\":{\"type\":\"ignore-previous-rules\"}},"
    "{\"trigger\":{\"url-filter\":\"^about:srcdoc#\"},\"action\":{\"type\":\"ignore-previous-rules\"}}"
    "]";

// Injected at document-start into ALL frames (main + sandboxed iframes).
// Mirrors the WebView2/WKWebView offline lockdown script and strips window.webkit from non-main
// frames before any iframe HTML or script executes so plugin/artifact code inside sandboxed
// iframes can never reach the native bridge.
static const char KETTU_OFFLINE_LOCKDOWN_JS[] =
    "(function () {\n"
    "  'use strict';\n"
    "  function disableProp(target, prop) {\n"
    "    if (!target) return;\n"
    "    try {\n"
    "      Object.defineProperty(target, prop, {\n"
    "        value: undefined,\n"
    "        writable: false,\n"
    "        enumerable: false,\n"
    "        configurable: false\n"
    "      });\n"
    "    } catch (_) {}\n"
    "  }\n"
    "  var isSubframe = false;\n"
    "  try { isSubframe = (window !== window.top); } catch (_) { isSubframe = true; }\n"
    "  if (isSubframe) {\n"
    "    if (globalThis.webkit) {\n"
    "      disableProp(globalThis.webkit.messageHandlers, 'kettu');\n"
    "      disableProp(globalThis.webkit, 'messageHandlers');\n"
    "    }\n"
    "    disableProp(globalThis, 'webkit');\n"
    "  }\n"
    "  var globalDisabled = [\n"
    "    'RTCPeerConnection',\n"
    "    'webkitRTCPeerConnection',\n"
    "    'mozRTCPeerConnection',\n"
    "    'RTCDataChannel',\n"
    "    'RTCSessionDescription',\n"
    "    'RTCIceCandidate',\n"
    "    'WebSocket',\n"
    "    'WebTransport',\n"
    "    'EventSource',\n"
    "    'SharedWorker',\n"
    "    'ServiceWorkerContainer',\n"
    "    'showOpenFilePicker',\n"
    "    'showSaveFilePicker',\n"
    "    'showDirectoryPicker',\n"
    "    'FileSystemFileHandle',\n"
    "    'FileSystemDirectoryHandle',\n"
    "    'FileSystemWritableFileStream'\n"
    "  ];\n"
    "  for (var i = 0; i < globalDisabled.length; i++) {\n"
    "    disableProp(globalThis, globalDisabled[i]);\n"
    "  }\n"
    "  var navDisabled = [\n"
    "    'sendBeacon',\n"
    "    'mediaDevices',\n"
    "    'usb',\n"
    "    'hid',\n"
    "    'serial',\n"
    "    'bluetooth',\n"
    "    'geolocation',\n"
    "    'credentials',\n"
    "    'serviceWorker',\n"
    "    'share'\n"
    "  ];\n"
    "  var navProto = typeof Navigator !== 'undefined' ? Navigator.prototype : null;\n"
    "  for (var j = 0; j < navDisabled.length; j++) {\n"
    "    disableProp(navProto, navDisabled[j]);\n"
    "    if (typeof navigator !== 'undefined') {\n"
    "      disableProp(navigator, navDisabled[j]);\n"
    "    }\n"
    "  }\n"
    "  function isAllowedResourceUrl(raw) {\n"
    "    if (typeof raw !== 'string') return false;\n"
    "    var s = raw.trim().toLowerCase();\n"
    "    return s.indexOf('data:') === 0 || s.indexOf('blob:') === 0;\n"
    "  }\n"
    "  if (typeof globalThis.fetch === 'function') {\n"
    "    var origFetch = globalThis.fetch.bind(globalThis);\n"
    "    try {\n"
    "      Object.defineProperty(globalThis, 'fetch', {\n"
    "        value: function (input, init) {\n"
    "          var url = typeof input === 'string' ? input : (input && typeof input.url === 'string' ? input.url : '');\n"
    "          if (!isAllowedResourceUrl(url)) {\n"
    "            return Promise.reject(new TypeError('Blocked offline resource request'));\n"
    "          }\n"
    "          return origFetch(input, init);\n"
    "        },\n"
    "        writable: false,\n"
    "        configurable: false\n"
    "      });\n"
    "    } catch (_) {}\n"
    "  }\n"
    "  if (typeof XMLHttpRequest !== 'undefined' && XMLHttpRequest.prototype && typeof XMLHttpRequest.prototype.open === 'function') {\n"
    "    var origOpen = XMLHttpRequest.prototype.open;\n"
    "    try {\n"
    "      Object.defineProperty(XMLHttpRequest.prototype, 'open', {\n"
    "        value: function (method, url) {\n"
    "          if (!isAllowedResourceUrl(String(url))) {\n"
    "            throw new Error('Blocked offline XMLHttpRequest');\n"
    "          }\n"
    "          return origOpen.apply(this, arguments);\n"
    "        },\n"
    "        writable: false,\n"
    "        configurable: false\n"
    "      });\n"
    "    } catch (_) {}\n"
    "  }\n"
    "})();";

// Injected at document-start into the main frame in capture mode only.
// Tracks document.fonts.ready, iframe loads (both inline srcdoc and dynamic srcdoc/src updates
// including opaque-origin sandboxed iframes), and two animation frames (with a short timer
// fallback when GtkOffscreenWindow's frame clock is throttled/headless).
static const char KETTU_CAPTURE_TRACKER_JS[] =
    "(function () {\n"
    "  'use strict';\n"
    "  var pendingFrames = new Set();\n"
    "  var settled = false;\n"
    "  function trackFrame(el, forceWait) {\n"
    "    if (!el || el.tagName !== 'IFRAME') return;\n"
    "    if (!forceWait && el.__kettuTracked) return;\n"
    "    el.__kettuTracked = true;\n"
    "    var hasContent = el.getAttribute('srcdoc') != null || Boolean(el.getAttribute('src'));\n"
    "    if (!forceWait && !hasContent) {\n"
    "      try {\n"
    "        if (el.contentDocument && el.contentDocument.readyState === 'complete') return;\n"
    "      } catch (_) {}\n"
    "    }\n"
    "    pendingFrames.add(el);\n"
    "    var finish = function () {\n"
    "      pendingFrames.delete(el);\n"
    "    };\n"
    "    el.addEventListener('load', finish, { once: true });\n"
    "    el.addEventListener('error', finish, { once: true });\n"
    "  }\n"
    "  function scan(root) {\n"
    "    if (!root) return;\n"
    "    if (root.tagName === 'IFRAME') trackFrame(root, false);\n"
    "    if (typeof root.querySelectorAll === 'function') {\n"
    "      var list = root.querySelectorAll('iframe');\n"
    "      for (var i = 0; i < list.length; i++) trackFrame(list[i], false);\n"
    "    }\n"
    "  }\n"
    "  try {\n"
    "    var obs = new MutationObserver(function (mutations) {\n"
    "      for (var i = 0; i < mutations.length; i++) {\n"
    "        var m = mutations[i];\n"
    "        if (m.type === 'attributes' && m.target && m.target.tagName === 'IFRAME') {\n"
    "          trackFrame(m.target, true);\n"
    "          continue;\n"
    "        }\n"
    "        var added = m.addedNodes;\n"
    "        for (var j = 0; j < added.length; j++) scan(added[j]);\n"
    "      }\n"
    "    });\n"
    "    obs.observe(document, {\n"
    "      childList: true,\n"
    "      subtree: true,\n"
    "      attributes: true,\n"
    "      attributeFilter: ['src', 'srcdoc']\n"
    "    });\n"
    "  } catch (_) {}\n"
    "  function finishPaint() {\n"
    "    var marked = false;\n"
    "    function markDone() {\n"
    "      if (marked) return;\n"
    "      marked = true;\n"
    "      globalThis.__kettuCaptureDone = true;\n"
    "    }\n"
    "    setTimeout(markDone, 120);\n"
    "    if (typeof requestAnimationFrame === 'function') {\n"
    "      requestAnimationFrame(function () {\n"
    "        requestAnimationFrame(markDone);\n"
    "      });\n"
    "    }\n"
    "  }\n"
    "  function waitFramesAndFonts() {\n"
    "    if (settled) return;\n"
    "    scan(document);\n"
    "    var fontPromise = (document.fonts && document.fonts.ready)\n"
    "      ? document.fonts.ready.catch(function () {})\n"
    "      : Promise.resolve();\n"
    "    var deadline = Date.now() + 4000;\n"
    "    function check() {\n"
    "      if (settled) return;\n"
    "      var subPending = false;\n"
    "      var iframes = document.querySelectorAll('iframe');\n"
    "      for (var i = 0; i < iframes.length; i++) {\n"
    "        try {\n"
    "          var fd = iframes[i].contentDocument;\n"
    "          if (fd && fd.readyState !== 'complete') { subPending = true; break; }\n"
    "          if (fd && fd.fonts && fd.fonts.status === 'loading') { subPending = true; break; }\n"
    "        } catch (_) {}\n"
    "      }\n"
    "      if ((pendingFrames.size === 0 && !subPending) || Date.now() >= deadline) {\n"
    "        settled = true;\n"
    "        finishPaint();\n"
    "        return;\n"
    "      }\n"
    "      setTimeout(check, 40);\n"
    "    }\n"
    "    fontPromise.then(check);\n"
    "  }\n"
    "  if (document.readyState === 'complete') {\n"
    "    waitFramesAndFonts();\n"
    "  } else {\n"
    "    window.addEventListener('load', waitFramesAndFonts, { once: true });\n"
    "  }\n"
    "})();";

typedef struct KettuApp {
  bool capture_mode;
  uint32_t surface_width;
  uint32_t surface_height;
  char *initial_title;
  char *initial_document;
  char *bootstrap_script;

  GtkWidget *window;
  WebKitWebView *web_view;
  WebKitWebContext *web_context;
  WebKitUserContentManager *content_manager;
  WebKitUserContentFilterStore *filter_store;
  char *rule_store_dir;

  GQueue *queued_evals;
  bool initial_load_pending;
  bool page_ready;
  bool closing;
  bool closed_sent;
  bool terminal_sent;
  bool capture_in_progress;
  bool main_loop_running;
  bool quit_requested;
  int exit_code;
  uint64_t load_generation;
  gint64 capture_ready_deadline_us;

  guint sigterm_source_id;
  guint sigint_source_id;
  guint capture_timeout_id;
  guint capture_poll_id;
  guint capture_settle_id;
} KettuApp;

typedef struct HostCommand {
  KettuApp *app;
  int op;
  char *title;
  char *payload;
} HostCommand;

typedef struct CaptureStepContext {
  KettuApp *app;
  uint64_t generation;
} CaptureStepContext;

static void kettu_scrub(void *buf, size_t len) {
  if (!buf || len == 0) return;
  volatile unsigned char *p = (volatile unsigned char *)buf;
  while (len--) {
    *p++ = 0;
  }
}

static void kettu_scrub_cstr(char *str) {
  if (!str) return;
  kettu_scrub(str, strlen(str));
}

static void kettu_free_scrubbed_glib(char **slot) {
  if (!slot || !*slot) return;
  kettu_scrub_cstr(*slot);
  g_free(*slot);
  *slot = NULL;
}

static void kettu_silent_print(const gchar *text) {
  (void)text;
}

static void kettu_silent_log(const gchar *domain,
                             GLogLevelFlags level,
                             const gchar *message,
                             gpointer user_data) {
  (void)domain;
  (void)level;
  (void)message;
  (void)user_data;
}

static uint32_t kettu_clamp_u32(uint32_t value, uint32_t min_val, uint32_t max_val) {
  if (value < min_val) return min_val;
  if (value > max_val) return max_val;
  return value;
}

static bool kettu_has_ascii_prefix_ignore_case(const char *value, const char *prefix) {
  if (!value || !prefix) return false;
  size_t prefix_len = strlen(prefix);
  return g_ascii_strncasecmp(value, prefix, prefix_len) == 0;
}

static bool kettu_is_allowed_top_level_uri(const char *uri) {
  if (!uri || uri[0] == '\0') return true;
  return g_ascii_strcasecmp(uri, "about:blank") == 0;
}

static bool kettu_is_allowed_subframe_uri(const char *uri) {
  if (!uri || uri[0] == '\0') return false;
  return g_ascii_strcasecmp(uri, "about:blank") == 0 ||
         kettu_has_ascii_prefix_ignore_case(uri, "about:blank#") ||
         g_ascii_strcasecmp(uri, "about:srcdoc") == 0 ||
         kettu_has_ascii_prefix_ignore_case(uri, "about:srcdoc#") ||
         kettu_has_ascii_prefix_ignore_case(uri, "data:") ||
         kettu_has_ascii_prefix_ignore_case(uri, "blob:");
}

static bool kettu_is_subframe_anchor_uri(const char *uri) {
  if (!uri || uri[0] == '\0') return false;
  return kettu_has_ascii_prefix_ignore_case(uri, "about:srcdoc#") ||
         kettu_has_ascii_prefix_ignore_case(uri, "about:blank#");
}

static bool kettu_is_allowed_navigation_action(const char *uri,
                                               WebKitNavigationType nav_type,
                                               bool is_redirect,
                                               bool is_user_gesture,
                                               bool initial_load_pending) {
  if (is_redirect) return false;

  if (initial_load_pending &&
      nav_type == WEBKIT_NAVIGATION_TYPE_OTHER &&
      !is_user_gesture &&
      kettu_is_allowed_top_level_uri(uri)) {
    return true;
  }

  if (nav_type == WEBKIT_NAVIGATION_TYPE_OTHER &&
      kettu_is_allowed_subframe_uri(uri)) {
    return true;
  }

  if (nav_type == WEBKIT_NAVIGATION_TYPE_LINK_CLICKED &&
      kettu_is_subframe_anchor_uri(uri)) {
    return true;
  }

  return false;
}

static bool kettu_is_allowed_response_uri(const char *uri, bool initial_load_pending) {
  if (initial_load_pending && kettu_is_allowed_top_level_uri(uri)) {
    return true;
  }
  return kettu_is_allowed_subframe_uri(uri);
}

static bool kettu_has_valid_png_signature(const void *data, size_t len) {
  static const uint8_t k_png_sig[8] = {0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A};
  if (!data || len < 24 || len > KETTU_MAX_CAPTURE_PNG_BYTES) return false;
  return memcmp(data, k_png_sig, sizeof(k_png_sig)) == 0;
}

static bool kettu_is_policy_or_cancel_error(const GError *error) {
  if (!error) return false;
  if (g_error_matches(error, WEBKIT_POLICY_ERROR,
                      WEBKIT_POLICY_ERROR_FRAME_LOAD_INTERRUPTED_BY_POLICY_CHANGE)) {
    return true;
  }
  if (g_error_matches(error, WEBKIT_NETWORK_ERROR, WEBKIT_NETWORK_ERROR_CANCELLED)) {
    return true;
  }
  if (g_error_matches(error, G_IO_ERROR, G_IO_ERROR_CANCELLED)) {
    return true;
  }
  return false;
}

static void kettu_set_bool_prop_if_present(GObject *obj, const char *name, gboolean value) {
  if (!obj || !name) return;
  if (g_object_class_find_property(G_OBJECT_GET_CLASS(obj), name) != NULL) {
    g_object_set(obj, name, value, NULL);
  }
}

static void kettu_remove_dir_recursive_depth(const char *path, int depth) {
  if (!path || path[0] == '\0' || depth > 8) return;
  if (g_file_test(path, G_FILE_TEST_IS_SYMLINK)) {
    (void)g_unlink(path);
    return;
  }
  GDir *dir = g_dir_open(path, 0, NULL);
  if (dir) {
    const gchar *name = NULL;
    while ((name = g_dir_read_name(dir)) != NULL) {
      gchar *child = g_build_filename(path, name, NULL);
      if (child) {
        if (g_file_test(child, G_FILE_TEST_IS_DIR) &&
            !g_file_test(child, G_FILE_TEST_IS_SYMLINK)) {
          kettu_remove_dir_recursive_depth(child, depth + 1);
        } else {
          (void)g_unlink(child);
        }
        g_free(child);
      }
    }
    g_dir_close(dir);
  }
  (void)g_rmdir(path);
}

static void kettu_cleanup_temp_store(KettuApp *app) {
  if (!app || !app->rule_store_dir) return;
  kettu_remove_dir_recursive_depth(app->rule_store_dir, 0);
  g_free(app->rule_store_dir);
  app->rule_store_dir = NULL;
}

static void kettu_clear_queued_evals(KettuApp *app) {
  if (!app || !app->queued_evals) return;
  while (!g_queue_is_empty(app->queued_evals)) {
    char *js = (char *)g_queue_pop_head(app->queued_evals);
    if (js) {
      kettu_scrub_cstr(js);
      g_free(js);
    }
  }
}

static void kettu_cancel_source(guint *source_id) {
  if (source_id && *source_id != 0) {
    g_source_remove(*source_id);
    *source_id = 0;
  }
}

static void kettu_shutdown(KettuApp *app, int exit_code, bool emit_closed);

static bool kettu_write_frame(KettuApp *app, uint8_t kind, const void *data, size_t len) {
  int ok = kettu_write(kind, data, len);
  if (!ok && app && !app->closing) {
    kettu_shutdown(app, 0, false);
  }
  return ok != 0;
}

static void kettu_send_error_and_stop(KettuApp *app, const char *code) {
  if (!app || app->terminal_sent) return;
  app->terminal_sent = true;
  app->closing = true;
  if (code) {
    (void)kettu_write(KETTU_FRAME_ERROR, code, strlen(code));
  }
  kettu_shutdown(app, 1, false);
}

static void kettu_send_closed_once(KettuApp *app) {
  if (!app || app->closed_sent || app->capture_mode) return;
  app->closed_sent = true;
  app->terminal_sent = true;
  (void)kettu_write(KETTU_FRAME_CLOSED, NULL, 0);
}

static void kettu_teardown_webview(KettuApp *app) {
  if (!app) return;

  if (app->content_manager) {
    g_signal_handlers_disconnect_by_data(app->content_manager, app);
    if (!app->capture_mode) {
      webkit_user_content_manager_unregister_script_message_handler(app->content_manager, "kettu");
    }
    webkit_user_content_manager_remove_all_scripts(app->content_manager);
    webkit_user_content_manager_remove_all_filters(app->content_manager);
  }

  if (app->web_view) {
    g_signal_handlers_disconnect_by_data(app->web_view, app);
    webkit_web_view_stop_loading(app->web_view);
  }

  if (app->web_context) {
    g_signal_handlers_disconnect_by_data(app->web_context, app);
  }

  if (app->window) {
    g_signal_handlers_disconnect_by_data(app->window, app);
    gtk_widget_hide(app->window);
    gtk_widget_destroy(app->window);
    app->window = NULL;
  }
  if (app->web_view) {
    gtk_widget_destroy(GTK_WIDGET(app->web_view));
    g_object_unref(app->web_view);
    app->web_view = NULL;
  }

  if (app->filter_store) {
    g_object_unref(app->filter_store);
    app->filter_store = NULL;
  }
  if (app->content_manager) {
    g_object_unref(app->content_manager);
    app->content_manager = NULL;
  }
  if (app->web_context) {
    g_object_unref(app->web_context);
    app->web_context = NULL;
  }
}

static void kettu_shutdown(KettuApp *app, int exit_code, bool emit_closed) {
  if (!app) return;
  if (app->exit_code == 0 || exit_code != 0) {
    app->exit_code = exit_code;
  }
  app->closing = true;

  kettu_cancel_source(&app->sigterm_source_id);
  kettu_cancel_source(&app->sigint_source_id);
  kettu_cancel_source(&app->capture_timeout_id);
  kettu_cancel_source(&app->capture_poll_id);
  kettu_cancel_source(&app->capture_settle_id);

  kettu_clear_queued_evals(app);
  kettu_free_scrubbed_glib(&app->initial_document);
  kettu_free_scrubbed_glib(&app->bootstrap_script);
  kettu_free_scrubbed_glib(&app->initial_title);

  if (emit_closed) {
    kettu_send_closed_once(app);
  }

  kettu_teardown_webview(app);
  kettu_cleanup_temp_store(app);

  if (app->main_loop_running && !app->quit_requested) {
    app->quit_requested = true;
    gtk_main_quit();
  }
}

static void kettu_eval_js_fire_and_forget(WebKitWebView *web_view, const char *js) {
  if (!web_view || !js || js[0] == '\0') return;
#if WEBKIT_CHECK_VERSION(2, 40, 0)
  webkit_web_view_evaluate_javascript(web_view, js, -1, NULL, NULL, NULL, NULL, NULL);
#else
  webkit_web_view_run_javascript(web_view, js, NULL, NULL, NULL);
#endif
}

static void kettu_flush_queued_evals(KettuApp *app) {
  if (!app || app->closing || !app->web_view || !app->page_ready || !app->queued_evals) return;
  while (!g_queue_is_empty(app->queued_evals)) {
    char *js = (char *)g_queue_pop_head(app->queued_evals);
    if (js) {
      kettu_eval_js_fire_and_forget(app->web_view, js);
      kettu_scrub_cstr(js);
      g_free(js);
    }
  }
}

static void kettu_load_html_document(KettuApp *app, const char *document) {
  if (!app || app->closing || !app->web_view || !document || document[0] == '\0') {
    kettu_send_error_and_stop(app, KETTU_ERR_FAILED);
    return;
  }
  app->load_generation += 1;
  app->page_ready = false;
  app->initial_load_pending = true;
  webkit_web_view_load_html(app->web_view, document, "about:blank");
}

// --- Background stdin reader (interactive mode only) ---

static void kettu_free_host_command(gpointer data) {
  HostCommand *cmd = (HostCommand *)data;
  if (!cmd) return;
  if (cmd->title) {
    kettu_scrub_cstr(cmd->title);
    free(cmd->title);
  }
  if (cmd->payload) {
    kettu_scrub_cstr(cmd->payload);
    free(cmd->payload);
  }
  g_free(cmd);
}

static gboolean kettu_handle_host_command_idle(gpointer data) {
  HostCommand *cmd = (HostCommand *)data;
  KettuApp *app = cmd ? cmd->app : NULL;
  if (!app || app->closing) {
    return G_SOURCE_REMOVE;
  }

  switch (cmd->op) {
    case KETTU_CMD_EOF:
      kettu_shutdown(app, 0, true);
      break;

    case KETTU_CMD_FOCUS:
      if (!app->capture_mode && app->window) {
        gtk_window_deiconify(GTK_WINDOW(app->window));
        gtk_window_present(GTK_WINDOW(app->window));
      }
      break;

    case KETTU_CMD_EVAL:
      if (app->web_view && cmd->payload && cmd->payload[0] != '\0') {
        if (!app->page_ready) {
          if (g_queue_get_length(app->queued_evals) >= KETTU_MAX_QUEUED_EVALS) {
            char *dropped = (char *)g_queue_pop_head(app->queued_evals);
            if (dropped) {
              kettu_scrub_cstr(dropped);
              g_free(dropped);
            }
          }
          g_queue_push_tail(app->queued_evals, g_strdup(cmd->payload));
        } else {
          kettu_eval_js_fire_and_forget(app->web_view, cmd->payload);
        }
      }
      break;

    case KETTU_CMD_RELOAD:
      if (app->web_view && cmd->payload && cmd->payload[0] != '\0') {
        if (strlen(cmd->payload) > KETTU_MAX_DOCUMENT_BYTES) {
          kettu_send_error_and_stop(app, KETTU_ERR_FAILED);
          break;
        }
        if (cmd->title && cmd->title[0] != '\0' && app->window) {
          gtk_window_set_title(GTK_WINDOW(app->window), cmd->title);
        }
        kettu_clear_queued_evals(app);
        kettu_load_html_document(app, cmd->payload);
      }
      break;

    default:
      break;
  }

  return G_SOURCE_REMOVE;
}

static gpointer kettu_reader_thread_main(gpointer data) {
  KettuApp *app = (KettuApp *)data;
  for (;;) {
    char *title = NULL;
    char *payload = NULL;
    int op = kettu_read(&title, &payload);

    HostCommand *cmd = g_new0(HostCommand, 1);
    cmd->app = app;
    cmd->op = op;
    cmd->title = title;
    cmd->payload = payload;

    g_idle_add_full(G_PRIORITY_DEFAULT,
                    kettu_handle_host_command_idle,
                    cmd,
                    kettu_free_host_command);

    if (op == KETTU_CMD_EOF) {
      break;
    }
  }
  return NULL;
}

static bool kettu_start_reader_thread(KettuApp *app) {
  GThread *thread = g_thread_new("kettu-reader", kettu_reader_thread_main, app);
  if (!thread) {
    return false;
  }
  g_thread_unref(thread);
  return true;
}

// --- Capture pipeline (hidden GtkOffscreenWindow -> Cairo/GdkPixbuf exact PNG) ---

static gboolean kettu_on_capture_timeout(gpointer user_data) {
  KettuApp *app = (KettuApp *)user_data;
  if (!app) return G_SOURCE_REMOVE;
  app->capture_timeout_id = 0;
  if (!app->closing && !app->terminal_sent) {
    kettu_send_error_and_stop(app, KETTU_ERR_FAILED);
  }
  return G_SOURCE_REMOVE;
}

static GdkPixbuf *kettu_surface_to_exact_pixbuf(cairo_surface_t *surface,
                                                uint32_t target_w,
                                                uint32_t target_h) {
  if (!surface || target_w == 0 || target_h == 0) return NULL;

  if (cairo_surface_get_type(surface) == CAIRO_SURFACE_TYPE_IMAGE) {
    int src_w = cairo_image_surface_get_width(surface);
    int src_h = cairo_image_surface_get_height(surface);
    if (src_w <= 0 || src_h <= 0) return NULL;

    cairo_surface_t *scaled =
        cairo_image_surface_create(CAIRO_FORMAT_ARGB32, (int)target_w, (int)target_h);
    if (!scaled || cairo_surface_status(scaled) != CAIRO_STATUS_SUCCESS) {
      if (scaled) cairo_surface_destroy(scaled);
      return NULL;
    }

    cairo_t *cr = cairo_create(scaled);
    if (!cr) {
      cairo_surface_destroy(scaled);
      return NULL;
    }

    double sx = 1.0;
    double sy = 1.0;
    cairo_surface_get_device_scale(surface, &sx, &sy);
    if (sx <= 0.0) sx = 1.0;
    if (sy <= 0.0) sy = 1.0;

    double logical_w = (double)src_w / sx;
    double logical_h = (double)src_h / sy;
    if (logical_w <= 0.0 || logical_h <= 0.0) {
      cairo_destroy(cr);
      cairo_surface_destroy(scaled);
      return NULL;
    }

    cairo_scale(cr, (double)target_w / logical_w, (double)target_h / logical_h);
    cairo_set_operator(cr, CAIRO_OPERATOR_SOURCE);
    cairo_set_source_surface(cr, surface, 0.0, 0.0);
    cairo_pattern_set_filter(cairo_get_source(cr), CAIRO_FILTER_BEST);
    cairo_paint(cr);
    cairo_destroy(cr);
    cairo_surface_flush(scaled);

    GdkPixbuf *pixbuf =
        gdk_pixbuf_get_from_surface(scaled, 0, 0, (gint)target_w, (gint)target_h);
    cairo_surface_destroy(scaled);
    return pixbuf;
  }

  GdkPixbuf *raw = gdk_pixbuf_get_from_surface(surface, 0, 0, (gint)target_w, (gint)target_h);
  if (!raw) return NULL;
  if ((uint32_t)gdk_pixbuf_get_width(raw) == target_w &&
      (uint32_t)gdk_pixbuf_get_height(raw) == target_h) {
    return raw;
  }
  GdkPixbuf *resized =
      gdk_pixbuf_scale_simple(raw, (int)target_w, (int)target_h, GDK_INTERP_BILINEAR);
  g_object_unref(raw);
  return resized;
}

static void kettu_on_snapshot_ready(GObject *source, GAsyncResult *res, gpointer user_data) {
  CaptureStepContext *ctx = (CaptureStepContext *)user_data;
  KettuApp *app = ctx ? ctx->app : NULL;
  uint64_t generation = ctx ? ctx->generation : 0;
  g_free(ctx);

  GError *err = NULL;
  cairo_surface_t *surface =
      webkit_web_view_get_snapshot_finish(WEBKIT_WEB_VIEW(source), res, &err);
  g_clear_error(&err);

  if (!app || app->closing || app->terminal_sent || generation != app->load_generation) {
    if (surface) cairo_surface_destroy(surface);
    return;
  }

  if (!surface) {
    kettu_send_error_and_stop(app, KETTU_ERR_FAILED);
    return;
  }

  GdkPixbuf *pixbuf =
      kettu_surface_to_exact_pixbuf(surface, app->surface_width, app->surface_height);
  cairo_surface_destroy(surface);

  if (!pixbuf) {
    kettu_send_error_and_stop(app, KETTU_ERR_FAILED);
    return;
  }

  gchar *png_buf = NULL;
  gsize png_len = 0;
  GError *png_err = NULL;
  gboolean encoded =
      gdk_pixbuf_save_to_buffer(pixbuf, &png_buf, &png_len, "png", &png_err, NULL);
  g_clear_error(&png_err);
  g_object_unref(pixbuf);

  if (!encoded || !kettu_has_valid_png_signature(png_buf, (size_t)png_len)) {
    g_free(png_buf);
    kettu_send_error_and_stop(app, KETTU_ERR_FAILED);
    return;
  }

  app->terminal_sent = true;
  int ok = kettu_write(KETTU_FRAME_PNG, png_buf, (size_t)png_len);
  g_free(png_buf);
  kettu_shutdown(app, ok ? 0 : 1, false);
}

static gboolean kettu_on_capture_settle_timer(gpointer user_data) {
  CaptureStepContext *ctx = (CaptureStepContext *)user_data;
  KettuApp *app = ctx ? ctx->app : NULL;
  uint64_t generation = ctx ? ctx->generation : 0;

  if (!app) return G_SOURCE_REMOVE;
  app->capture_settle_id = 0;
  if (app->closing || app->terminal_sent || generation != app->load_generation || !app->web_view) {
    return G_SOURCE_REMOVE;
  }

  CaptureStepContext *snap_ctx = g_new0(CaptureStepContext, 1);
  snap_ctx->app = app;
  snap_ctx->generation = generation;
  webkit_web_view_get_snapshot(app->web_view,
                               WEBKIT_SNAPSHOT_REGION_VISIBLE,
                               WEBKIT_SNAPSHOT_OPTIONS_NONE,
                               NULL,
                               kettu_on_snapshot_ready,
                               snap_ctx);
  return G_SOURCE_REMOVE;
}

static void kettu_poll_capture_readiness(KettuApp *app, uint64_t generation);

static gboolean kettu_on_capture_poll_timer(gpointer user_data) {
  CaptureStepContext *ctx = (CaptureStepContext *)user_data;
  KettuApp *app = ctx ? ctx->app : NULL;
  uint64_t generation = ctx ? ctx->generation : 0;

  if (!app) return G_SOURCE_REMOVE;
  app->capture_poll_id = 0;
  kettu_poll_capture_readiness(app, generation);
  return G_SOURCE_REMOVE;
}

static void kettu_on_capture_probe_done(GObject *source, GAsyncResult *res, gpointer user_data) {
  CaptureStepContext *ctx = (CaptureStepContext *)user_data;
  KettuApp *app = ctx ? ctx->app : NULL;
  uint64_t generation = ctx ? ctx->generation : 0;
  g_free(ctx);

  bool ready = false;
  GError *err = NULL;
#if WEBKIT_CHECK_VERSION(2, 40, 0)
  JSCValue *val = webkit_web_view_evaluate_javascript_finish(WEBKIT_WEB_VIEW(source), res, &err);
  if (val) {
    if (!err && jsc_value_is_boolean(val) && jsc_value_to_boolean(val)) {
      ready = true;
    }
    g_object_unref(val);
  }
#else
  WebKitJavascriptResult *js_res =
      webkit_web_view_run_javascript_finish(WEBKIT_WEB_VIEW(source), res, &err);
  if (js_res) {
    JSCValue *val = webkit_javascript_result_get_js_value(js_res);
    if (!err && val && jsc_value_is_boolean(val) && jsc_value_to_boolean(val)) {
      ready = true;
    }
    webkit_javascript_result_unref(js_res);
  }
#endif
  g_clear_error(&err);

  if (!app || app->closing || app->terminal_sent || generation != app->load_generation ||
      !app->web_view) {
    return;
  }

  if (ready || g_get_monotonic_time() >= app->capture_ready_deadline_us) {
    CaptureStepContext *settle_ctx = g_new0(CaptureStepContext, 1);
    settle_ctx->app = app;
    settle_ctx->generation = generation;
    kettu_cancel_source(&app->capture_settle_id);
    app->capture_settle_id = g_timeout_add_full(G_PRIORITY_DEFAULT,
                                                KETTU_CAPTURE_PAINT_SETTLE_MS,
                                                kettu_on_capture_settle_timer,
                                                settle_ctx,
                                                g_free);
    return;
  }

  CaptureStepContext *next_ctx = g_new0(CaptureStepContext, 1);
  next_ctx->app = app;
  next_ctx->generation = generation;
  kettu_cancel_source(&app->capture_poll_id);
  app->capture_poll_id = g_timeout_add_full(G_PRIORITY_DEFAULT,
                                            KETTU_CAPTURE_POLL_INTERVAL_MS,
                                            kettu_on_capture_poll_timer,
                                            next_ctx,
                                            g_free);
}

static void kettu_poll_capture_readiness(KettuApp *app, uint64_t generation) {
  if (!app || app->closing || app->terminal_sent || generation != app->load_generation ||
      !app->web_view) {
    return;
  }

  CaptureStepContext *ctx = g_new0(CaptureStepContext, 1);
  ctx->app = app;
  ctx->generation = generation;

  static const char k_probe[] = "Boolean(globalThis.__kettuCaptureDone)";
#if WEBKIT_CHECK_VERSION(2, 40, 0)
  webkit_web_view_evaluate_javascript(app->web_view,
                                      k_probe,
                                      -1,
                                      NULL,
                                      NULL,
                                      NULL,
                                      kettu_on_capture_probe_done,
                                      ctx);
#else
  webkit_web_view_run_javascript(app->web_view,
                                 k_probe,
                                 NULL,
                                 kettu_on_capture_probe_done,
                                 ctx);
#endif
}

static void kettu_begin_capture_readiness(KettuApp *app, uint64_t generation) {
  if (!app || app->closing || app->capture_in_progress || generation != app->load_generation) {
    return;
  }
  app->capture_in_progress = true;
  app->capture_ready_deadline_us = g_get_monotonic_time() + KETTU_CAPTURE_READY_MAX_WAIT_US;
  kettu_poll_capture_readiness(app, generation);
}

// --- WebKitGTK signal handlers ---

static void kettu_on_script_message(WebKitUserContentManager *manager,
                                    WebKitJavascriptResult *js_result,
                                    gpointer user_data) {
  (void)manager;
  KettuApp *app = (KettuApp *)user_data;
  if (!app || app->closing || app->capture_mode || !app->web_view || !js_result) return;

  // Top-level document must stay at about:blank; subframes have window.webkit stripped at
  // document-start and never receive the host bridge token.
  if (!kettu_is_allowed_top_level_uri(webkit_web_view_get_uri(app->web_view))) return;

  JSCValue *val = webkit_javascript_result_get_js_value(js_result);
  if (!val || !jsc_value_is_string(val)) return;

  gchar *utf8 = jsc_value_to_string(val);
  if (!utf8) return;

  size_t len = strlen(utf8);
  if (len > 0 && len <= KETTU_MAX_WEB_MESSAGE_BYTES) {
    (void)kettu_write_frame(app, KETTU_FRAME_MESSAGE, utf8, len);
  }
  kettu_scrub(utf8, len);
  g_free(utf8);
}

static gboolean kettu_on_decide_policy(WebKitWebView *web_view,
                                       WebKitPolicyDecision *decision,
                                       WebKitPolicyDecisionType decision_type,
                                       gpointer user_data) {
  (void)web_view;
  KettuApp *app = (KettuApp *)user_data;
  if (!app || app->closing) {
    webkit_policy_decision_ignore(decision);
    return TRUE;
  }

  switch (decision_type) {
    case WEBKIT_POLICY_DECISION_TYPE_NEW_WINDOW_ACTION:
      webkit_policy_decision_ignore(decision);
      return TRUE;

    case WEBKIT_POLICY_DECISION_TYPE_NAVIGATION_ACTION: {
      WebKitNavigationPolicyDecision *nav_dec = WEBKIT_NAVIGATION_POLICY_DECISION(decision);
      WebKitNavigationAction *action =
          webkit_navigation_policy_decision_get_navigation_action(nav_dec);
      WebKitURIRequest *req = action ? webkit_navigation_action_get_request(action) : NULL;
      const char *uri = req ? webkit_uri_request_get_uri(req) : NULL;
      WebKitNavigationType nav_type = action
          ? webkit_navigation_action_get_navigation_type(action)
          : WEBKIT_NAVIGATION_TYPE_OTHER;
      bool is_redirect = action && webkit_navigation_action_is_redirect(action);
      bool is_user = action && webkit_navigation_action_is_user_gesture(action);

      if (kettu_is_allowed_navigation_action(uri, nav_type, is_redirect, is_user,
                                             app->initial_load_pending)) {
        webkit_policy_decision_use(decision);
      } else {
        webkit_policy_decision_ignore(decision);
      }
      return TRUE;
    }

    case WEBKIT_POLICY_DECISION_TYPE_RESPONSE: {
      WebKitResponsePolicyDecision *resp_dec = WEBKIT_RESPONSE_POLICY_DECISION(decision);
      if (!webkit_response_policy_decision_is_mime_type_supported(resp_dec)) {
        webkit_policy_decision_ignore(decision);
        return TRUE;
      }
      WebKitURIResponse *resp = webkit_response_policy_decision_get_response(resp_dec);
      const char *uri = resp ? webkit_uri_response_get_uri(resp) : NULL;
      if (kettu_is_allowed_response_uri(uri, app->initial_load_pending)) {
        webkit_policy_decision_use(decision);
      } else {
        webkit_policy_decision_ignore(decision);
      }
      return TRUE;
    }

    default:
      webkit_policy_decision_ignore(decision);
      return TRUE;
  }
}

static void kettu_on_load_changed(WebKitWebView *web_view,
                                  WebKitLoadEvent load_event,
                                  gpointer user_data) {
  KettuApp *app = (KettuApp *)user_data;
  if (!app || app->closing) return;

  if (load_event == WEBKIT_LOAD_COMMITTED) {
    if (!kettu_is_allowed_top_level_uri(webkit_web_view_get_uri(web_view))) {
      webkit_web_view_stop_loading(web_view);
      kettu_send_error_and_stop(app, KETTU_ERR_FAILED);
    }
    return;
  }

  if (load_event != WEBKIT_LOAD_FINISHED) return;

  app->initial_load_pending = false;
  if (!kettu_is_allowed_top_level_uri(webkit_web_view_get_uri(web_view))) {
    kettu_send_error_and_stop(app, KETTU_ERR_FAILED);
    return;
  }

  app->page_ready = true;
  if (app->capture_mode) {
    kettu_begin_capture_readiness(app, app->load_generation);
    return;
  }

  if (kettu_write_frame(app, KETTU_FRAME_READY, NULL, 0)) {
    kettu_flush_queued_evals(app);
  }
}

static gboolean kettu_on_load_failed(WebKitWebView *web_view,
                                     WebKitLoadEvent load_event,
                                     gchar *failing_uri,
                                     GError *error,
                                     gpointer user_data) {
  (void)web_view;
  (void)load_event;
  (void)failing_uri;
  KettuApp *app = (KettuApp *)user_data;
  if (!app || app->closing) return TRUE;
  if (kettu_is_policy_or_cancel_error(error)) return TRUE;
  if (!app->initial_load_pending) return TRUE;

  app->initial_load_pending = false;
  kettu_send_error_and_stop(app, KETTU_ERR_FAILED);
  return TRUE;
}

static void kettu_on_web_process_terminated(WebKitWebView *web_view,
                                            WebKitWebProcessTerminationReason reason,
                                            gpointer user_data) {
  (void)web_view;
  (void)reason;
  KettuApp *app = (KettuApp *)user_data;
  if (!app || app->closing) return;
  kettu_send_error_and_stop(app, KETTU_ERR_FAILED);
}

static void kettu_on_download_started(WebKitWebContext *context,
                                      WebKitDownload *download,
                                      gpointer user_data) {
  (void)context;
  (void)user_data;
  if (download) {
    webkit_download_cancel(download);
  }
}

static GtkWidget *kettu_on_create_web_view(WebKitWebView *web_view,
                                           WebKitNavigationAction *action,
                                           gpointer user_data) {
  (void)web_view;
  (void)action;
  (void)user_data;
  return NULL;
}

static gboolean kettu_on_context_menu(WebKitWebView *web_view,
                                      WebKitContextMenu *menu,
                                      GdkEvent *event,
                                      WebKitHitTestResult *hit_test,
                                      gpointer user_data) {
  (void)web_view;
  (void)menu;
  (void)event;
  (void)hit_test;
  (void)user_data;
  return TRUE;
}

static gboolean kettu_on_script_dialog(WebKitWebView *web_view,
                                       WebKitScriptDialog *dialog,
                                       gpointer user_data) {
  (void)web_view;
  (void)user_data;
  if (dialog) {
    WebKitScriptDialogType type = webkit_script_dialog_get_dialog_type(dialog);
    if (type == WEBKIT_SCRIPT_DIALOG_BEFORE_UNLOAD_CONFIRM) {
      webkit_script_dialog_confirm_set_confirmed(dialog, TRUE);
    } else if (type == WEBKIT_SCRIPT_DIALOG_CONFIRM) {
      webkit_script_dialog_confirm_set_confirmed(dialog, FALSE);
    } else if (type == WEBKIT_SCRIPT_DIALOG_PROMPT) {
      webkit_script_dialog_prompt_set_text(dialog, NULL);
    }
  }
  return TRUE;
}

static gboolean kettu_on_permission_request(WebKitWebView *web_view,
                                            WebKitPermissionRequest *request,
                                            gpointer user_data) {
  (void)web_view;
  (void)user_data;
  if (request) {
    webkit_permission_request_deny(request);
  }
  return TRUE;
}

static gboolean kettu_on_run_file_chooser(WebKitWebView *web_view,
                                          WebKitFileChooserRequest *request,
                                          gpointer user_data) {
  (void)web_view;
  (void)user_data;
  if (request) {
    webkit_file_chooser_request_cancel(request);
  }
  return TRUE;
}

static gboolean kettu_on_authenticate(WebKitWebView *web_view,
                                      WebKitAuthenticationRequest *request,
                                      gpointer user_data) {
  (void)web_view;
  (void)user_data;
  if (request) {
    webkit_authentication_request_cancel(request);
  }
  return TRUE;
}

static gboolean kettu_on_show_notification(WebKitWebView *web_view,
                                           WebKitNotification *notification,
                                           gpointer user_data) {
  (void)web_view;
  (void)user_data;
  if (notification) {
    webkit_notification_close(notification);
  }
  return TRUE;
}

static void kettu_on_web_view_close(WebKitWebView *web_view, gpointer user_data) {
  (void)web_view;
  KettuApp *app = (KettuApp *)user_data;
  if (!app || app->closing) return;
  kettu_shutdown(app, 0, !app->capture_mode);
}

static gboolean kettu_on_window_delete(GtkWidget *widget, GdkEvent *event, gpointer user_data) {
  (void)widget;
  (void)event;
  KettuApp *app = (KettuApp *)user_data;
  if (!app || app->closing) return TRUE;
  kettu_shutdown(app, 0, !app->capture_mode);
  return TRUE;
}

static gboolean kettu_on_sigterm(gpointer user_data) {
  KettuApp *app = (KettuApp *)user_data;
  if (!app) return G_SOURCE_REMOVE;
  app->sigterm_source_id = 0;
  if (!app->closing) {
    kettu_shutdown(app, 0, !app->capture_mode);
  }
  return G_SOURCE_REMOVE;
}

static gboolean kettu_on_sigint(gpointer user_data) {
  KettuApp *app = (KettuApp *)user_data;
  if (!app) return G_SOURCE_REMOVE;
  app->sigint_source_id = 0;
  if (!app->closing) {
    kettu_shutdown(app, 0, !app->capture_mode);
  }
  return G_SOURCE_REMOVE;
}

// --- Content filter compilation & initial load ---

static void kettu_on_filter_saved(GObject *source, GAsyncResult *res, gpointer user_data) {
  KettuApp *app = (KettuApp *)user_data;
  GError *err = NULL;
  WebKitUserContentFilter *filter =
      webkit_user_content_filter_store_save_finish(WEBKIT_USER_CONTENT_FILTER_STORE(source),
                                                   res,
                                                   &err);
  g_clear_error(&err);

  if (!app || app->closing) {
    if (filter) webkit_user_content_filter_unref(filter);
    return;
  }

  if (!filter || !app->content_manager) {
    if (filter) webkit_user_content_filter_unref(filter);
    kettu_send_error_and_stop(app, KETTU_ERR_FAILED);
    return;
  }

  webkit_user_content_manager_add_filter(app->content_manager, filter);
  webkit_user_content_filter_unref(filter);

  if (!app->initial_document || app->initial_document[0] == '\0') {
    kettu_send_error_and_stop(app, KETTU_ERR_FAILED);
    return;
  }

  char *doc = app->initial_document;
  app->initial_document = NULL;
  kettu_load_html_document(app, doc);
  kettu_scrub_cstr(doc);
  g_free(doc);
}

static bool kettu_setup_window_and_webview(KettuApp *app) {
  if (!app || !app->initial_document || app->initial_document[0] == '\0') {
    kettu_send_error_and_stop(app, KETTU_ERR_FAILED);
    return false;
  }

  app->web_context = webkit_web_context_new_ephemeral();
  if (!app->web_context) {
    kettu_send_error_and_stop(app, KETTU_ERR_UNAVAILABLE);
    return false;
  }
  webkit_web_context_set_cache_model(app->web_context, WEBKIT_CACHE_MODEL_DOCUMENT_VIEWER);
  webkit_web_context_set_spell_checking_enabled(app->web_context, FALSE);
  webkit_web_context_set_automation_allowed(app->web_context, FALSE);

  WebKitCookieManager *cookie_mgr = webkit_web_context_get_cookie_manager(app->web_context);
  if (cookie_mgr) {
    webkit_cookie_manager_set_accept_policy(cookie_mgr, WEBKIT_COOKIE_POLICY_ACCEPT_NEVER);
  }

  WebKitWebsiteDataManager *data_mgr =
      webkit_web_context_get_website_data_manager(app->web_context);
  if (data_mgr) {
    WebKitNetworkProxySettings *proxy =
        webkit_network_proxy_settings_new("http://127.0.0.1:0", NULL);
    if (!proxy) {
      kettu_send_error_and_stop(app, KETTU_ERR_FAILED);
      return false;
    }
    webkit_website_data_manager_set_network_proxy_settings(
        data_mgr, WEBKIT_NETWORK_PROXY_MODE_CUSTOM, proxy);
    webkit_network_proxy_settings_free(proxy);
  }

  g_signal_connect(app->web_context,
                   "download-started",
                   G_CALLBACK(kettu_on_download_started),
                   app);

  WebKitSettings *settings = webkit_settings_new();
  if (!settings) {
    kettu_send_error_and_stop(app, KETTU_ERR_UNAVAILABLE);
    return false;
  }
  webkit_settings_set_enable_javascript(settings, TRUE);
  webkit_settings_set_enable_javascript_markup(settings, TRUE);
  webkit_settings_set_javascript_can_open_windows_automatically(settings, FALSE);
  webkit_settings_set_javascript_can_access_clipboard(settings, FALSE);
  webkit_settings_set_enable_developer_extras(settings, FALSE);
  webkit_settings_set_enable_write_console_messages_to_stdout(settings, FALSE);
  webkit_settings_set_enable_fullscreen(settings, FALSE);
  webkit_settings_set_enable_html5_database(settings, FALSE);
  webkit_settings_set_enable_html5_local_storage(settings, FALSE);
  webkit_settings_set_enable_page_cache(settings, FALSE);
  webkit_settings_set_enable_media_stream(settings, FALSE);
  webkit_settings_set_enable_mediasource(settings, FALSE);
  webkit_settings_set_enable_encrypted_media(settings, FALSE);
  webkit_settings_set_allow_file_access_from_file_urls(settings, FALSE);
  webkit_settings_set_allow_universal_access_from_file_urls(settings, FALSE);
  webkit_settings_set_allow_top_navigation_to_data_urls(settings, FALSE);
  webkit_settings_set_enable_back_forward_navigation_gestures(settings, FALSE);
  webkit_settings_set_media_playback_requires_user_gesture(settings, TRUE);
  if (app->capture_mode) {
    // Software Cairo painting avoids EGL/DMA-BUF blank frames inside GtkOffscreenWindow.
    webkit_settings_set_hardware_acceleration_policy(
        settings, WEBKIT_HARDWARE_ACCELERATION_POLICY_NEVER);
  }
  kettu_set_bool_prop_if_present(G_OBJECT(settings), "enable-webrtc", FALSE);
  kettu_set_bool_prop_if_present(G_OBJECT(settings), "enable-dns-prefetching", FALSE);
  kettu_set_bool_prop_if_present(G_OBJECT(settings), "enable-hyperlink-auditing", FALSE);
  kettu_set_bool_prop_if_present(G_OBJECT(settings), "enable-offline-web-application-cache", FALSE);

  app->content_manager = webkit_user_content_manager_new();
  if (!app->content_manager) {
    g_object_unref(settings);
    kettu_send_error_and_stop(app, KETTU_ERR_UNAVAILABLE);
    return false;
  }

  // 1. All-frame offline & subframe isolation lockdown at document-start.
  WebKitUserScript *lockdown = webkit_user_script_new(
      KETTU_OFFLINE_LOCKDOWN_JS,
      WEBKIT_USER_CONTENT_INJECT_ALL_FRAMES,
      WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_START,
      NULL,
      NULL);
  webkit_user_content_manager_add_script(app->content_manager, lockdown);
  webkit_user_script_unref(lockdown);

  // 2. Capture readiness tracker (main frame only, capture mode only).
  if (app->capture_mode) {
    WebKitUserScript *tracker = webkit_user_script_new(
        KETTU_CAPTURE_TRACKER_JS,
        WEBKIT_USER_CONTENT_INJECT_TOP_FRAME,
        WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_START,
        NULL,
        NULL);
    webkit_user_content_manager_add_script(app->content_manager, tracker);
    webkit_user_script_unref(tracker);
  }

  // 3. Host bootstrap script (main frame only, document-start).
  if (!app->capture_mode && app->bootstrap_script && app->bootstrap_script[0] != '\0') {
    WebKitUserScript *bootstrap = webkit_user_script_new(
        app->bootstrap_script,
        WEBKIT_USER_CONTENT_INJECT_TOP_FRAME,
        WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_START,
        NULL,
        NULL);
    webkit_user_content_manager_add_script(app->content_manager, bootstrap);
    webkit_user_script_unref(bootstrap);
    kettu_free_scrubbed_glib(&app->bootstrap_script);
  }

  if (!app->capture_mode) {
    if (!webkit_user_content_manager_register_script_message_handler(app->content_manager,
                                                                     "kettu")) {
      g_object_unref(settings);
      kettu_send_error_and_stop(app, KETTU_ERR_FAILED);
      return false;
    }
    g_signal_connect(app->content_manager,
                     "script-message-received::kettu",
                     G_CALLBACK(kettu_on_script_message),
                     app);
  }

  app->web_view = WEBKIT_WEB_VIEW(g_object_new(WEBKIT_TYPE_WEB_VIEW,
                                               "web-context", app->web_context,
                                               "user-content-manager", app->content_manager,
                                               "settings", settings,
                                               NULL));
  g_object_unref(settings);
  if (!app->web_view) {
    kettu_send_error_and_stop(app, KETTU_ERR_UNAVAILABLE);
    return false;
  }
  g_object_ref_sink(app->web_view);

  gtk_drag_dest_unset(GTK_WIDGET(app->web_view));

  g_signal_connect(app->web_view, "decide-policy", G_CALLBACK(kettu_on_decide_policy), app);
  g_signal_connect(app->web_view, "load-changed", G_CALLBACK(kettu_on_load_changed), app);
  g_signal_connect(app->web_view, "load-failed", G_CALLBACK(kettu_on_load_failed), app);
  g_signal_connect(app->web_view,
                   "web-process-terminated",
                   G_CALLBACK(kettu_on_web_process_terminated),
                   app);
  g_signal_connect(app->web_view, "create", G_CALLBACK(kettu_on_create_web_view), app);
  g_signal_connect(app->web_view, "context-menu", G_CALLBACK(kettu_on_context_menu), app);
  g_signal_connect(app->web_view, "script-dialog", G_CALLBACK(kettu_on_script_dialog), app);
  g_signal_connect(app->web_view,
                   "permission-request",
                   G_CALLBACK(kettu_on_permission_request),
                   app);
  g_signal_connect(app->web_view,
                   "run-file-chooser",
                   G_CALLBACK(kettu_on_run_file_chooser),
                   app);
  g_signal_connect(app->web_view, "authenticate", G_CALLBACK(kettu_on_authenticate), app);
  g_signal_connect(app->web_view,
                   "show-notification",
                   G_CALLBACK(kettu_on_show_notification),
                   app);
  g_signal_connect(app->web_view, "close", G_CALLBACK(kettu_on_web_view_close), app);

  if (app->capture_mode) {
    app->window = gtk_offscreen_window_new();
    if (!app->window) {
      kettu_send_error_and_stop(app, KETTU_ERR_FAILED);
      return false;
    }
    gtk_window_set_default_size(GTK_WINDOW(app->window),
                                (gint)app->surface_width,
                                (gint)app->surface_height);
    gtk_widget_set_size_request(app->window,
                                (gint)app->surface_width,
                                (gint)app->surface_height);
    gtk_widget_set_size_request(GTK_WIDGET(app->web_view),
                                (gint)app->surface_width,
                                (gint)app->surface_height);
    gtk_container_add(GTK_CONTAINER(app->window), GTK_WIDGET(app->web_view));
    gtk_widget_show_all(app->window);
    app->capture_timeout_id =
        g_timeout_add(KETTU_CAPTURE_TOTAL_TIMEOUT_MS, kettu_on_capture_timeout, app);
  } else {
    app->window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    if (!app->window) {
      kettu_send_error_and_stop(app, KETTU_ERR_FAILED);
      return false;
    }
    gtk_window_set_title(GTK_WINDOW(app->window),
                         (app->initial_title && app->initial_title[0] != '\0')
                             ? app->initial_title
                             : "Kettu");
    gtk_window_set_default_size(GTK_WINDOW(app->window),
                                (gint)app->surface_width,
                                (gint)app->surface_height);
    gtk_window_set_position(GTK_WINDOW(app->window), GTK_WIN_POS_CENTER);
    GdkGeometry hints;
    memset(&hints, 0, sizeof(hints));
    hints.min_width = (gint)KETTU_MIN_WIDTH;
    hints.min_height = (gint)KETTU_MIN_HEIGHT;
    gtk_window_set_geometry_hints(GTK_WINDOW(app->window), NULL, &hints, GDK_HINT_MIN_SIZE);
    g_signal_connect(app->window, "delete-event", G_CALLBACK(kettu_on_window_delete), app);
    gtk_container_add(GTK_CONTAINER(app->window), GTK_WIDGET(app->web_view));
    gtk_widget_show_all(app->window);
    gtk_window_present(GTK_WINDOW(app->window));

    if (!kettu_start_reader_thread(app)) {
      kettu_send_error_and_stop(app, KETTU_ERR_FAILED);
      return false;
    }
  }

  app->rule_store_dir = g_dir_make_tmp("kettu-webkit-rules-XXXXXX", NULL);
  if (!app->rule_store_dir) {
    kettu_send_error_and_stop(app, KETTU_ERR_FAILED);
    return false;
  }
  app->filter_store = webkit_user_content_filter_store_new(app->rule_store_dir);
  if (!app->filter_store) {
    kettu_send_error_and_stop(app, KETTU_ERR_FAILED);
    return false;
  }

  GBytes *rule_bytes =
      g_bytes_new_static(KETTU_OFFLINE_CONTENT_RULES, sizeof(KETTU_OFFLINE_CONTENT_RULES) - 1);
  webkit_user_content_filter_store_save(app->filter_store,
                                        "kettu-offline-allowlist",
                                        rule_bytes,
                                        NULL,
                                        kettu_on_filter_saved,
                                        app);
  g_bytes_unref(rule_bytes);
  return true;
}

int main(int argc, char *argv[]) {
  (void)argc;
  (void)argv;
  signal(SIGPIPE, SIG_IGN);

  g_set_print_handler(kettu_silent_print);
  g_set_printerr_handler(kettu_silent_print);
  g_log_set_default_handler(kettu_silent_log, NULL);

  KettuSurface config;
  memset(&config, 0, sizeof(config));
  if (!kettu_start(&config)) {
    (void)kettu_write(KETTU_FRAME_ERROR, KETTU_ERR_FAILED, strlen(KETTU_ERR_FAILED));
    kettu_free(&config);
    return 1;
  }

  if (!config.document || config.document[0] == '\0' ||
      strlen(config.document) > KETTU_MAX_DOCUMENT_BYTES) {
    (void)kettu_write(KETTU_FRAME_ERROR, KETTU_ERR_FAILED, strlen(KETTU_ERR_FAILED));
    kettu_free(&config);
    return 1;
  }

  if (!gtk_init_check(NULL, NULL)) {
    (void)kettu_write(KETTU_FRAME_ERROR, KETTU_ERR_UNAVAILABLE, strlen(KETTU_ERR_UNAVAILABLE));
    kettu_free(&config);
    return 1;
  }

  KettuApp *app = g_new0(KettuApp, 1);
  app->capture_mode = (config.capture != 0);
  uint32_t raw_w = config.width ? config.width : KETTU_DEFAULT_WIDTH;
  uint32_t raw_h = config.height ? config.height : KETTU_DEFAULT_HEIGHT;
  if (app->capture_mode) {
    app->surface_width = kettu_clamp_u32(raw_w, KETTU_CAPTURE_MIN_DIM, KETTU_CAPTURE_MAX_WIDTH);
    app->surface_height = kettu_clamp_u32(raw_h, KETTU_CAPTURE_MIN_DIM, KETTU_CAPTURE_MAX_HEIGHT);
  } else {
    app->surface_width = kettu_clamp_u32(raw_w, KETTU_MIN_WIDTH, KETTU_MAX_WINDOW_DIM);
    app->surface_height = kettu_clamp_u32(raw_h, KETTU_MIN_HEIGHT, KETTU_MAX_WINDOW_DIM);
  }

  app->initial_title =
      (config.title && config.title[0] != '\0') ? g_strdup(config.title) : g_strdup("Kettu");
  app->initial_document = g_strdup(config.document);
  app->bootstrap_script =
      (config.bootstrap && config.bootstrap[0] != '\0') ? g_strdup(config.bootstrap) : NULL;
  app->queued_evals = g_queue_new();

  // Scrub and release raw config buffers immediately so large documents are not held twice.
  kettu_scrub_cstr(config.title);
  kettu_scrub_cstr(config.document);
  kettu_scrub_cstr(config.bootstrap);
  kettu_free(&config);

  app->sigterm_source_id = g_unix_signal_add(SIGTERM, kettu_on_sigterm, app);
  app->sigint_source_id = g_unix_signal_add(SIGINT, kettu_on_sigint, app);

  if (kettu_setup_window_and_webview(app) && !app->closing) {
    app->main_loop_running = true;
    gtk_main();
    app->main_loop_running = false;
  }

  // Keep `app` struct allocated until process exit in case a detached reader thread is still
  // blocked in kettu_read(); all heavy buffers, widgets, and temp dirs are already released.
  int exit_code = app->exit_code;
  if (app->queued_evals) {
    kettu_clear_queued_evals(app);
    g_queue_free(app->queued_evals);
    app->queued_evals = NULL;
  }
  kettu_cleanup_temp_store(app);
  return exit_code;
}
