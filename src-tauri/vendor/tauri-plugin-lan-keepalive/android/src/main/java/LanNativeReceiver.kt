// Copyright 2024-2026 OpenJC (https://www.openjc.cc)
// SPDX-License-Identifier: Apache-2.0 OR MIT
package app.tauri.lankeepalive

import android.content.ContentValues
import android.content.Context
import android.database.sqlite.SQLiteDatabase
import android.database.sqlite.SQLiteException
import android.os.Build
import android.provider.Settings
import android.util.Log
import org.json.JSONObject
import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.InputStream
import java.io.OutputStream
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.net.NetworkInterface
import java.net.ServerSocket
import java.net.Socket
import java.net.URLDecoder
import java.security.MessageDigest
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Android 原生局域网接收器。
 *
 * Rust 主进程存活时由 Rust 监听 47778；主进程被回收后，前台服务独立监听 47779，
 * 继续发现设备、接收文本/文件、落共享 SQLite 并弹系统通知。应用重新打开后
 * Rust 从同一 DB 恢复历史，因此用户不会丢消息。
 */
class LanNativeReceiver(
    private val context: Context,
    sharedDir: String,
    private val httpPort: Int,
) {
    companion object {
        private const val TAG = "LanNativeReceiver"
        private const val DISCOVERY_PORT = 47777
        private const val MAX_BODY_BYTES = 32 * 1024 * 1024
    }

    private val sharedDir = File(sharedDir.ifBlank { File(context.filesDir, "JC Shell/lan-shared").absolutePath })
    private val running = AtomicBoolean(false)
    private var server: ServerSocket? = null
    private var serverThread: Thread? = null
    private var heartbeatThread: Thread? = null

    @Volatile
    var appRunning: Boolean = false

    /** 最近一次收到 HTTP 请求的时间戳：服务停止前据此判断是否仍在接收文件 */
    @Volatile
    private var lastRequestAt: Long = 0

    /** 8 秒内有过 HTTP 请求即视为活跃（分片间隔远小于此），此时不能停服务，否则传输中断 */
    fun recentlyActive(): Boolean = System.currentTimeMillis() - lastRequestAt < 8000

    fun start() {
        if (!running.compareAndSet(false, true)) return
        runCatching { sharedDir.mkdirs() }
        startHttpServer()
        startHeartbeat()
    }

    fun stop() {
        if (!running.compareAndSet(true, false)) return
        runCatching { server?.close() }
        server = null
        heartbeatThread?.interrupt()
        serverThread?.interrupt()
        heartbeatThread = null
        serverThread = null
    }

    fun updateAppRunning(value: Boolean) {
        appRunning = value
    }

    private fun startHeartbeat() {
        val thread = Thread({
            try {
                while (running.get()) {
                    if (!appRunning) {
                        runCatching { sendHeartbeat() }
                            .onFailure { Log.w(TAG, "发送设备心跳失败: ${it.message}") }
                    }
                    // 停止服务时会 interrupt 本线程；必须吞掉中断异常，
                    // 否则 Android 默认未捕获异常处理会直接杀掉整个应用进程。
                    try {
                        Thread.sleep(3000)
                    } catch (_: InterruptedException) {
                        break
                    }
                }
            } catch (e: Exception) {
                Log.e(TAG, "心跳线程异常退出", e)
            }
        }, "jc-lan-heartbeat").apply {
            isDaemon = true
        }
        heartbeatThread = thread
        thread.start()
    }

    private fun sendHeartbeat() {
        val installationId = Settings.Secure.getString(
            context.contentResolver, Settings.Secure.ANDROID_ID
        ).orEmpty()
        if (installationId.isBlank()) return
        val id = sha256("Android:$installationId").take(32)
        val name = runCatching {
            Settings.Secure.getString(context.contentResolver, "bluetooth_name")
        }.getOrNull()?.takeIf { it.isNotBlank() } ?: Build.MODEL.ifBlank { "Android Device" }
        val payload = JSONObject()
            .put("id", id)
            .put("installation_id", id)
            .put("name", name)
            .put("platform", LanPlatform.name)
            .put("port", httpPort)
            .put("ver", 5)
            .put("ip", localIpv4())
            .put("file_pull", true)
            .put("reply", false)
            .put("app_running", false)
            .toString().toByteArray(Charsets.UTF_8)
        DatagramSocket().use { socket ->
            socket.broadcast = true
            val address = InetAddress.getByName("255.255.255.255")
            socket.send(DatagramPacket(payload, payload.size, address, DISCOVERY_PORT))
        }
    }

    private fun startHttpServer() {
        val thread = Thread({
            try {
                while (running.get()) {
                    try {
                        val bound = ServerSocket()
                        bound.reuseAddress = true
                        bound.bind(java.net.InetSocketAddress(httpPort))
                        server = bound
                        Log.i(TAG, "原生离线接收器已监听 $httpPort")
                        while (running.get()) {
                            val socket = bound.accept()
                            Thread({
                                // 客户端在传输中断开/超时会让套接字读写抛异常；
                                // 线程内未捕获异常会被 Android 当作进程级崩溃处理。
                                try {
                                    handleSocket(socket)
                                } catch (e: Exception) {
                                    Log.w(TAG, "处理互传连接异常: ${e.message}")
                                }
                            }, "jc-lan-http").apply {
                                isDaemon = true
                                start()
                            }
                        }
                    } catch (e: Exception) {
                        if (running.get()) {
                            Log.w(TAG, "HTTP 监听失败，3 秒后重试: ${e.message}")
                            try {
                                Thread.sleep(3000)
                            } catch (_: InterruptedException) {
                                break
                            }
                        }
                    } finally {
                        runCatching { server?.close() }
                        server = null
                    }
                }
            } catch (e: Exception) {
                Log.e(TAG, "HTTP 监听线程异常退出", e)
            }
        }, "jc-lan-server").apply {
            isDaemon = true
        }
        serverThread = thread
        thread.start()
    }

    private fun handleSocket(socket: Socket) {
        socket.use {
            it.soTimeout = 15_000
            val input = BufferedInputStream(it.getInputStream())
            val requestLine = readLine(input) ?: return
            lastRequestAt = System.currentTimeMillis()
            val parts = requestLine.split(' ')
            if (parts.size < 2) return
            val method = parts[0]
            val target = parts[1]
            var contentLength = 0
            while (true) {
                val line = readLine(input) ?: break
                if (line.isEmpty()) break
                val index = line.indexOf(':')
                if (index > 0 && line.substring(0, index).trim().equals("Content-Length", true)) {
                    contentLength = line.substring(index + 1).trim().toIntOrNull() ?: 0
                }
            }
            if (contentLength < 0 || contentLength > MAX_BODY_BYTES) {
                writeResponse(it, "413 Payload Too Large", "text/plain", "too large".toByteArray())
                return
            }
            val body = ByteArray(contentLength)
            var offset = 0
            while (offset < contentLength) {
                val read = input.read(body, offset, contentLength - offset)
                if (read < 0) break
                offset += read
            }
            val bodyBytes = if (offset == contentLength) body else body.copyOf(offset)
            val remoteIp = socket.inetAddress?.hostAddress.orEmpty()
            val path = target.substringBefore('?')
            val query = parseQuery(target.substringAfter('?', ""))
            val (status, contentType, response) = try {
                when {
                    method == "GET" && (path == "/health" || path == "/ping") -> Triple(
                        "200 OK", "application/json", pingJson().toByteArray()
                    )
                    method == "POST" && path == "/text" -> handleText(bodyBytes, remoteIp)
                    method == "POST" && path == "/offer" -> handleOffer(bodyBytes, remoteIp)
                    method == "POST" && path == "/chunk" -> handleChunk(query, bodyBytes)
                    method == "POST" && path == "/done" -> handleDone(query)
                    method == "POST" && path == "/cancel" -> handleCancel(query)
                    else -> Triple("404 Not Found", "text/plain", "not found".toByteArray())
                }
            } catch (e: Exception) {
                Log.e(TAG, "处理互传请求失败", e)
                Triple(
                    "500 Internal Server Error",
                    "text/plain",
                    (e.message ?: "internal error").toByteArray()
                )
            }
            writeResponse(it, status, contentType, response)
        }
    }

    private fun handleText(body: ByteArray, remoteIp: String): Triple<String, String, ByteArray> {
        val payload = runCatching { JSONObject(String(body, Charsets.UTF_8)) }.getOrNull()
            ?: return Triple("400 Bad Request", "text/plain", "invalid json".toByteArray())
        val id = payload.optString("id").ifBlank { randomId() }
        val peerId = payload.optString("from_id")
        val peerName = payload.optString("from")
        val text = payload.optString("text")
        val now = System.currentTimeMillis()
        val session = canonicalSession(peerId, peerName)
        rememberPeer(session, peerId, peerName, remoteIp)
        val inserted = openDb().use { db ->
            val values = ContentValues().apply {
                put("id", id)
                put("session_key", session)
                put("direction", "in")
                put("kind", "text")
                put("peer_id", peerId)
                put("peer_name", peerName)
                put("text", text)
                put("file_json", "")
                put("ts", now)
                put("read", 0)
            }
            val rowId = db.insertWithOnConflict("lan_message", null, values, SQLiteDatabase.CONFLICT_IGNORE)
            if (rowId >= 0) {
                true
            } else {
                db.rawQuery("SELECT 1 FROM lan_message WHERE id=?", arrayOf(id)).use { cursor ->
                    if (!cursor.moveToFirst()) throw SQLiteException("消息写入失败")
                }
                false
            }
        }
        if (inserted) {
            runCatching { showMessageNotification("$peerName 发来消息", text, session) }
                .onFailure { Log.w(TAG, "发送消息通知失败: ${it.message}") }
        }
        return Triple("200 OK", "application/json", """{"ok":true}""".toByteArray())
    }

    private fun handleOffer(body: ByteArray, remoteIp: String): Triple<String, String, ByteArray> {
        val payload = runCatching { JSONObject(String(body, Charsets.UTF_8)) }.getOrNull()
            ?: return Triple("400 Bad Request", "text/plain", "invalid json".toByteArray())
        val id = payload.optString("id").ifBlank { randomId() }
        val peerId = payload.optString("from_id")
        val peerName = payload.optString("from")
        val name = safeFileName(payload.optString("name").ifBlank { "file" })
        val size = payload.optLong("size", 0L).coerceAtLeast(0L)
        val mime = payload.optString("mime", "application/octet-stream")
        val rawSession = payload.optString("session_key").ifBlank { peerId }
        val session = canonicalSession(rawSession, peerName)
        rememberPeer(session, peerId, peerName, remoteIp)
        val dir = File(sharedDir, "lan-inbox/${safeSessionKey(session)}").apply { mkdirs() }
        val part = File(dir, "$id.part")
        val resumeFrom = if (part.exists()) part.length().coerceAtMost(size) else 0L
        if (resumeFrom == 0L) part.writeBytes(byteArrayOf())
        val transfer = JSONObject()
            .put("id", id)
            .put("direction", "in")
            .put("peerName", peerName)
            .put("peerId", peerId)
            .put("name", name)
            .put("size", size)
            .put("received", resumeFrom)
            .put("status", "receiving")
            .put("path", part.absolutePath)
            .put("mime", mime)
            .put("sessionKey", session)
            .put("resumable", true)
        upsertTransfer(transfer)
        // 立刻写入 receiving 状态的消息行：GUI 轮询共享 DB 时能马上显示气泡和进度条，
        // 而不是等整个文件收完才突然出现
        runCatching { upsertFileMessage(transfer) }
        val response = JSONObject().put("ok", true).put("resume_from", resumeFrom).toString()
        return Triple("200 OK", "application/json", response.toByteArray())
    }

    private fun handleChunk(query: Map<String, String>, body: ByteArray): Triple<String, String, ByteArray> {
        val id = query["id"].orEmpty()
        if (id.isBlank()) return Triple("400 Bad Request", "text/plain", "missing id".toByteArray())
        val offset = query["offset"]?.toLongOrNull() ?: 0L
        val resumable = (query["v"]?.toIntOrNull() ?: 2) >= 3
        val transfer = findTransfer(id)
            ?: return Triple("404 Not Found", "text/plain", "unknown transfer".toByteArray())
        val path = File(transfer.optString("path"))
        val size = transfer.optLong("size", 0L)
        runCatching {
            if (resumable) {
                java.io.RandomAccessFile(path, "rw").use { file ->
                    file.seek(offset.coerceAtLeast(0L))
                    file.write(body)
                }
            } else {
                path.parentFile?.mkdirs()
                java.io.FileOutputStream(path, true).use { it.write(body) }
            }
        }.onFailure {
            return Triple("500 Internal Server Error", "text/plain", it.message?.toByteArray() ?: byteArrayOf())
        }
        val oldReceived = transfer.optLong("received", 0L)
        val received = if (resumable) {
            (offset + body.size).coerceAtMost(size)
        } else {
            (oldReceived + body.size).coerceAtMost(size)
        }
        transfer.put("received", received)
        upsertTransfer(transfer)
        // 节流回写消息行（≥800ms 一次）：GUI 的 2s 轮询据此刷新进度条
        val now = System.currentTimeMillis()
        val last = messageWriteAt[id] ?: 0L
        if (now - last >= 800) {
            messageWriteAt[id] = now
            runCatching { upsertFileMessage(transfer) }
        }
        return Triple("200 OK", "application/json", """{"ok":true}""".toByteArray())
    }

    private fun handleDone(query: Map<String, String>): Triple<String, String, ByteArray> {
        val id = query["id"].orEmpty()
        val transfer = findTransfer(id)
            ?: return Triple("404 Not Found", "text/plain", "unknown transfer".toByteArray())
        val part = File(transfer.optString("path"))
        val name = safeFileName(transfer.optString("name").ifBlank { "file" })
        val finalFile = File(part.parentFile, "${id}_$name")
        if (part.exists() && !part.renameTo(finalFile)) {
            part.copyTo(finalFile, overwrite = true)
            part.delete()
        }
        transfer.put("status", "done")
        transfer.put("path", finalFile.absolutePath)
        transfer.put("received", transfer.optLong("size", 0L))
        upsertTransfer(transfer)
        messageWriteAt.remove(id)
        val now = System.currentTimeMillis()
        // 接收中已写入 receiving 消息行（供进度条），done 时多为 UPDATE 而非 INSERT；
        // 是否通知不能看 INSERT 是否成功，而看此前是否已经处于 done 状态（防重复通知）。
        val shouldNotify = openDb().use { db ->
            val alreadyDone = db.rawQuery("SELECT file_json FROM lan_message WHERE id=?", arrayOf(id)).use { cursor ->
                if (cursor.moveToFirst()) {
                    runCatching { JSONObject(cursor.getString(0)).optString("status") == "done" }.getOrDefault(false)
                } else false
            }
            val values = ContentValues().apply {
                put("id", id)
                put("session_key", transfer.optString("sessionKey"))
                put("direction", "in")
                put("kind", "file")
                put("peer_id", transfer.optString("peerId"))
                put("peer_name", transfer.optString("peerName"))
                put("text", "")
                put("file_json", transfer.toString())
                put("ts", now)
                put("read", 0)
            }
            val rowId = db.insertWithOnConflict("lan_message", null, values, SQLiteDatabase.CONFLICT_IGNORE)
            if (rowId < 0) {
                db.execSQL(
                    "UPDATE lan_message SET file_json=? WHERE id=?",
                    arrayOf(transfer.toString(), id),
                )
            }
            !alreadyDone
        }
        val peerName = transfer.optString("peerName")
        if (shouldNotify) {
            runCatching {
                showMessageNotification(
                    "$peerName 发来文件",
                    "$name 已保存到 JC Shell 文件夹",
                    transfer.optString("sessionKey"),
                )
            }.onFailure { Log.w(TAG, "发送文件通知失败: ${it.message}") }
        }
        return Triple("200 OK", "application/json", """{"ok":true}""".toByteArray())
    }

    private fun handleCancel(query: Map<String, String>): Triple<String, String, ByteArray> {
        val id = query["id"].orEmpty()
        val transfer = findTransfer(id) ?: return Triple("404 Not Found", "text/plain", "unknown transfer".toByteArray())
        transfer.put("status", "cancelled")
        upsertTransfer(transfer)
        runCatching { upsertFileMessage(transfer) }
        messageWriteAt.remove(id)
        return Triple("200 OK", "application/json", """{"ok":true}""".toByteArray())
    }

    /** 消息行节流写表（按 transfer id 记录上次回写时间） */
    private val messageWriteAt = java.util.concurrent.ConcurrentHashMap<String, Long>()

    /** 把文件传输当前状态写入 lan_message（不存在则插入），供 GUI 轮询显示进度 */
    private fun upsertFileMessage(transfer: JSONObject) {
        val id = transfer.optString("id")
        if (id.isBlank()) return
        openDb().use { db ->
            val values = ContentValues().apply {
                put("id", id)
                put("session_key", transfer.optString("sessionKey"))
                put("direction", "in")
                put("kind", "file")
                put("peer_id", transfer.optString("peerId"))
                put("peer_name", transfer.optString("peerName"))
                put("text", "")
                put("file_json", transfer.toString())
                put("ts", System.currentTimeMillis())
                put("read", 0)
            }
            val rowId = db.insertWithOnConflict("lan_message", null, values, SQLiteDatabase.CONFLICT_IGNORE)
            if (rowId < 0) {
                db.execSQL("UPDATE lan_message SET file_json=? WHERE id=?", arrayOf(transfer.toString(), id))
            }
        }
    }

    private fun pingJson(): String = JSONObject()
        .put("id", deviceId())
        .put("name", deviceName())
        .put("platform", LanPlatform.name)
        .put("ip", localIpv4())
        .put("port", httpPort)
        .toString()

    private fun openDb(): SQLiteDatabase {
        val dbFile = File(sharedDir, "lan.db")
        dbFile.parentFile?.mkdirs()
        val db = SQLiteDatabase.openOrCreateDatabase(dbFile, null)
        db.rawQuery("PRAGMA busy_timeout=5000", null).use { it.moveToFirst() }
        db.execSQL(
            """CREATE TABLE IF NOT EXISTS lan_device (
                id TEXT PRIMARY KEY NOT NULL, installation_id TEXT NOT NULL DEFAULT '',
                name TEXT NOT NULL, platform TEXT NOT NULL DEFAULT '',
                ip TEXT NOT NULL DEFAULT '', port INTEGER NOT NULL DEFAULT 0,
                last_seen INTEGER NOT NULL DEFAULT 0, app_running INTEGER NOT NULL DEFAULT 0,
                app_running_at INTEGER NOT NULL DEFAULT 0, file_pull INTEGER NOT NULL DEFAULT 0,
                installed_at INTEGER NOT NULL)"""
        )
        db.execSQL(
            """CREATE TABLE IF NOT EXISTS lan_message (
                id TEXT PRIMARY KEY NOT NULL, session_key TEXT NOT NULL, direction TEXT NOT NULL,
                kind TEXT NOT NULL, peer_id TEXT NOT NULL DEFAULT '', peer_name TEXT NOT NULL DEFAULT '',
                text TEXT NOT NULL DEFAULT '', file_json TEXT NOT NULL DEFAULT '',
                ts INTEGER NOT NULL, read INTEGER NOT NULL DEFAULT 0)"""
        )
        db.execSQL(
            """CREATE TABLE IF NOT EXISTS lan_transfer (
                id TEXT PRIMARY KEY NOT NULL, direction TEXT NOT NULL, peer_id TEXT NOT NULL DEFAULT '',
                name TEXT NOT NULL, size INTEGER NOT NULL DEFAULT 0, received INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL, path TEXT NOT NULL DEFAULT '', session_key TEXT NOT NULL DEFAULT '',
                updated_at INTEGER NOT NULL)"""
        )
        return db
    }

    private fun canonicalSession(peerId: String, peerName: String): String {
        openDb().use { db ->
            if (peerId.isNotBlank()) {
                db.rawQuery(
                    "SELECT id FROM lan_device WHERE id=? OR installation_id=? ORDER BY CASE WHEN id=? THEN 0 ELSE 1 END, last_seen DESC LIMIT 1",
                    arrayOf(peerId, peerId, peerId),
                ).use { cursor ->
                    if (cursor.moveToFirst()) return cursor.getString(0)
                }
            }
            if (peerName.isNotBlank()) {
                db.rawQuery(
                    "SELECT id FROM lan_device WHERE name=? ORDER BY last_seen DESC LIMIT 1",
                    arrayOf(peerName),
                ).use { cursor ->
                    if (cursor.moveToFirst()) return cursor.getString(0)
                }
            }
        }
        return if (peerId.isBlank()) "name:$peerName" else peerId
    }

    private fun rememberPeer(session: String, peerId: String, peerName: String, remoteIp: String) {
        if (session.isBlank() || (peerName.isBlank() && remoteIp.isBlank())) return
        val now = System.currentTimeMillis()
        openDb().use { db ->
            db.execSQL(
                """INSERT OR IGNORE INTO lan_device
                   (id, installation_id, name, platform, ip, port, last_seen, app_running,
                    app_running_at, file_pull, installed_at)
                   VALUES (?, ?, ?, '', ?, 0, ?, 0, 0, 1, ?)""",
                arrayOf<Any>(session, peerId, peerName, remoteIp, now, now),
            )
            db.execSQL(
                """UPDATE lan_device
                   SET name=CASE WHEN ?<>'' THEN ? ELSE name END,
                       ip=CASE WHEN ?<>'' THEN ? ELSE ip END,
                       installation_id=CASE WHEN installation_id='' AND ?<>'' THEN ? ELSE installation_id END
                   WHERE id=?""",
                arrayOf(peerName, peerName, remoteIp, remoteIp, peerId, peerId, session),
            )
        }
    }

    private fun upsertTransfer(transfer: JSONObject) {
        val now = System.currentTimeMillis()
        openDb().use { db ->
            val values = ContentValues().apply {
                put("id", transfer.optString("id"))
                put("direction", transfer.optString("direction", "in"))
                put("peer_id", transfer.optString("peerId"))
                put("name", transfer.optString("name"))
                put("size", transfer.optLong("size", 0L))
                put("received", transfer.optLong("received", 0L))
                put("status", transfer.optString("status"))
                put("path", transfer.optString("path"))
                put("session_key", transfer.optString("sessionKey"))
                put("updated_at", now)
            }
            db.insertWithOnConflict("lan_transfer", null, values, SQLiteDatabase.CONFLICT_REPLACE)
        }
    }

    private fun findTransfer(id: String): JSONObject? {
        openDb().use { db ->
            db.rawQuery("SELECT * FROM lan_transfer WHERE id=?", arrayOf(id)).use { cursor ->
                if (!cursor.moveToFirst()) return null
                return JSONObject().apply {
                    put("id", cursor.getString(cursor.getColumnIndexOrThrow("id")))
                    put("direction", cursor.getString(cursor.getColumnIndexOrThrow("direction")))
                    put("peerId", cursor.getString(cursor.getColumnIndexOrThrow("peer_id")))
                    put("name", cursor.getString(cursor.getColumnIndexOrThrow("name")))
                    put("size", cursor.getLong(cursor.getColumnIndexOrThrow("size")))
                    put("received", cursor.getLong(cursor.getColumnIndexOrThrow("received")))
                    put("status", cursor.getString(cursor.getColumnIndexOrThrow("status")))
                    put("path", cursor.getString(cursor.getColumnIndexOrThrow("path")))
                    put("sessionKey", cursor.getString(cursor.getColumnIndexOrThrow("session_key")))
                    put("mime", "application/octet-stream")
                    put("resumable", true)
                }
            }
        }
        return null
    }

    private fun showMessageNotification(title: String, body: String, session: String) {
        if (!LanNotifications.permissionGranted(context)) return
        val deepLink = "jc-shell://transfer?open=${android.net.Uri.encode(session)}"
        LanNotifications.post(context, title, body, deepLink, session.hashCode())
    }

    private fun readLine(input: InputStream): String? {
        val output = ByteArrayOutputStream()
        while (true) {
            val value = input.read()
            if (value < 0) return if (output.size() == 0) null else output.toString("UTF-8")
            if (value == '\n'.code) {
                val line = output.toString("UTF-8")
                return line.removeSuffix("\r")
            }
            output.write(value)
            if (output.size() > 8192) return null
        }
    }

    private fun writeResponse(socket: Socket, status: String, contentType: String, body: ByteArray) {
        val headers = buildString {
            append("HTTP/1.1 ").append(status).append("\r\n")
            append("Content-Type: ").append(contentType).append("\r\n")
            append("Content-Length: ").append(body.size).append("\r\n")
            append("Connection: close\r\n\r\n")
        }.toByteArray(Charsets.UTF_8)
        val output: OutputStream = BufferedOutputStream(socket.getOutputStream())
        output.write(headers)
        output.write(body)
        output.flush()
    }

    private fun parseQuery(raw: String): Map<String, String> {
        if (raw.isBlank()) return emptyMap()
        return raw.split('&').mapNotNull { item ->
            val parts = item.split('=', limit = 2)
            if (parts.isEmpty()) return@mapNotNull null
            val key = URLDecoder.decode(parts[0], "UTF-8")
            val value = if (parts.size > 1) URLDecoder.decode(parts[1], "UTF-8") else ""
            key to value
        }.toMap()
    }

    private fun deviceId(): String {
        val installationId = Settings.Secure.getString(
            context.contentResolver, Settings.Secure.ANDROID_ID
        ).orEmpty()
        return sha256("Android:$installationId").take(32)
    }

    private fun deviceName(): String = runCatching {
        Settings.Secure.getString(context.contentResolver, "bluetooth_name")
    }.getOrNull()?.takeIf { it.isNotBlank() } ?: Build.MODEL.ifBlank { "Android Device" }

    private fun localIpv4(): String = runCatching {
        NetworkInterface.getNetworkInterfaces().asSequence()
            .filter { it.isUp && !it.isLoopback }
            .flatMap { it.inetAddresses.asSequence() }
            .firstOrNull { !it.isLoopbackAddress && it.address.size == 4 }
            ?.hostAddress.orEmpty()
    }.getOrDefault("")

    private fun sha256(value: String): String {
        val digest = MessageDigest.getInstance("SHA-256").digest(value.toByteArray(Charsets.UTF_8))
        return digest.joinToString("") { "%02x".format(it.toInt() and 0xff) }
    }

    private fun randomId(): String = java.util.UUID.randomUUID().toString().replace("-", "").take(32)

    private fun safeFileName(name: String): String =
        name.substringAfterLast('/').substringAfterLast('\\')
            .replace(Regex("[^\\w.\\-]"), "_")
            .ifBlank { "file" }

    private fun safeSessionKey(value: String): String =
        value.replace(Regex("[^A-Za-z0-9._-]"), "_").ifBlank { "unknown" }
}
