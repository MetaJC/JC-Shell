// Copyright 2024-2026 OpenJC (https://www.openjc.cc)
// SPDX-License-Identifier: Apache-2.0 OR MIT
package app.tauri.lankeepalive

import android.content.ContentValues
import android.content.Context
import android.database.sqlite.SQLiteDatabase
import android.database.sqlite.SQLiteException
import android.os.Build
import android.provider.Settings
import android.system.ErrnoException
import android.system.Os
import android.system.OsConstants
import android.util.Log
// 使用 beginTransactionNonExclusive 替代 KTX exclusive transaction，避免与主进程 sqlx 共享库写事务互相阻塞。
import org.json.JSONObject
import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.FilterInputStream
import java.io.InputStream
import java.io.OutputStream
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.net.NetworkInterface
import java.net.ServerSocket
import java.net.Socket
import java.net.SocketTimeoutException
import java.net.URLDecoder
import java.security.MessageDigest
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.Semaphore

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
        private const val MAX_BODY_BYTES = 2 * 1024 * 1024
        private const val MAX_CHUNK_BYTES = 2 * 1024 * 1024
        private const val MAX_HEADER_BYTES = 32 * 1024
        private const val MAX_HEADER_COUNT = 100
        private const val MAX_HTTP_CONNECTIONS = 16
        private const val TRANSFER_LOCK_STRIPES = 64
        private const val MAX_HTTP_REQUEST_MILLIS = 60_000L
        private const val HTTP_IDLE_TIMEOUT_MILLIS = 15_000
    }

    private val sharedDir = File(sharedDir.ifBlank { File(context.filesDir, "JC Shell/lan-shared").absolutePath })
    private val running = AtomicBoolean(false)
    private val httpConnectionSlots = Semaphore(MAX_HTTP_CONNECTIONS)
    private val transferLocks = Array(TRANSFER_LOCK_STRIPES) { Any() }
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
                    runCatching { sendHeartbeat() }
                        .onFailure { Log.w(TAG, "发送设备心跳失败: ${it.message}") }
                    // 停止服务时会 interrupt 本线程；必须吞掉中断异常，
                    // 否则 Android 默认未捕获异常处理会直接杀掉整个应用进程。
                    try {
                        Thread.sleep(2000)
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
            .put("app_running", LanUiState.isForeground(context))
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
                            if (!httpConnectionSlots.tryAcquire()) {
                                runCatching {
                                    writeResponse(socket.getOutputStream(), "503 Service Unavailable", "text/plain", "busy".toByteArray())
                                }
                                runCatching { socket.close() }
                                continue
                            }
                            Thread({
                                // 客户端在传输中断开/超时会让套接字读写抛异常；
                                // 线程内未捕获异常会被 Android 当作进程级崩溃处理。
                                try {
                                    socket.use { HttpConnection(it).serve() }
                                } catch (e: Exception) {
                                    Log.w(TAG, "处理互传连接异常: ${e.message}")
                                } finally {
                                    httpConnectionSlots.release()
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

    /** 每个连接由独立线程串行处理，数据库按需打开，心跳探测不占数据库连接。 */
    private inner class HttpConnection(private val socket: Socket) {
        private val source = RequestInput(socket)
        private val input = BufferedInputStream(source)
        private val output = BufferedOutputStream(socket.getOutputStream())
        private val database = lazy(LazyThreadSafetyMode.NONE) { openDb() }
        private var chunkBuffer: ByteArray? = null

        fun serve() {
            socket.tcpNoDelay = true
            try {
                while (running.get()) {
                    source.beginRequest()
                    val requestLine = try {
                        readLine(input) ?: break
                    } catch (_: SocketTimeoutException) {
                        break // 长连接空闲超时，正常释放连接槽。
                    }
                    try {
                        if (!handleRequest(requestLine)) break
                    } catch (_: SocketTimeoutException) {
                        writeResponse(output, "408 Request Timeout", "text/plain", "request timed out".toByteArray())
                        break
                    }
                }
            } finally {
                if (database.isInitialized()) database.value.close()
            }
        }

        private fun handleRequest(requestLine: String): Boolean {
            lastRequestAt = System.currentTimeMillis()
            var headerBytes = requestLine.toByteArray(Charsets.UTF_8).size + 2
            if (headerBytes > MAX_HEADER_BYTES) {
                writeResponse(output, "431 Request Header Fields Too Large", "text/plain", "headers too large".toByteArray())
                return false
            }
            val parts = requestLine.split(' ')
            if (parts.size != 3 || parts[2] !in listOf("HTTP/1.1", "HTTP/1.0")) {
                writeResponse(output, "400 Bad Request", "text/plain", "invalid request line".toByteArray())
                return false
            }
            var keepAlive = parts[2] == "HTTP/1.1"
            val method = parts[0]
            val target = parts[1]
            var contentLength: Int? = null
            var headerCount = 0
            var malformedHeaders = false
            while (true) {
                val line = readLine(input)
                if (line == null) {
                    writeResponse(output, "400 Bad Request", "text/plain", "incomplete headers".toByteArray())
                    return false
                }
                if (line.isEmpty()) break
                headerCount += 1
                headerBytes += line.toByteArray(Charsets.UTF_8).size + 2
                if (headerCount > MAX_HEADER_COUNT || headerBytes > MAX_HEADER_BYTES) {
                    writeResponse(output, "431 Request Header Fields Too Large", "text/plain", "headers too large".toByteArray())
                    return false
                }
                val index = line.indexOf(':')
                if (index <= 0) {
                    malformedHeaders = true
                    continue
                }
                val name = line.substring(0, index).trim()
                val value = line.substring(index + 1).trim()
                if (name.equals("Content-Length", true)) {
                    if (contentLength != null || value.isEmpty() || value.any { ch -> !ch.isDigit() }) {
                        malformedHeaders = true
                    } else {
                        contentLength = value.toIntOrNull()
                        if (contentLength == null) malformedHeaders = true
                    }
                } else if (name.equals("Connection", true)) {
                    if (value.split(',').any { it.trim().equals("close", true) }) keepAlive = false
                } else if (name.equals("Transfer-Encoding", true)) {
                    malformedHeaders = true
                }
            }
            if (malformedHeaders) {
                writeResponse(output, "400 Bad Request", "text/plain", "invalid request headers".toByteArray())
                return false
            }
            val bodyLength = contentLength ?: 0
            if (bodyLength > MAX_BODY_BYTES) {
                writeResponse(output, "413 Payload Too Large", "text/plain", "too large".toByteArray())
                return false
            }
            val path = target.substringBefore('?')
            // 同尺寸分片串行处理，响应发出后才会复用数组，避免每片重新分配 2 MiB。
            val body = if (method == "POST" && path == "/chunk") {
                chunkBuffer?.takeIf { it.size == bodyLength } ?: ByteArray(bodyLength).also { chunkBuffer = it }
            } else {
                chunkBuffer = null
                ByteArray(bodyLength)
            }
            var offset = 0
            while (offset < bodyLength) {
                val read = input.read(body, offset, bodyLength - offset)
                if (read < 0) break
                offset += read
            }
            if (offset != bodyLength) {
                writeResponse(output, "400 Bad Request", "text/plain", "incomplete request body".toByteArray())
                return false
            }
            val remoteIp = socket.inetAddress?.hostAddress.orEmpty()
            val query = parseQuery(target.substringAfter('?', ""))
            val transferId = when (path) {
                "/offer" -> runCatching { JSONObject(String(body, Charsets.UTF_8)).optString("id") }.getOrNull()
                "/chunk", "/done", "/cancel" -> query["id"]
                else -> null
            }
            val route = {
                try {
                    when {
                        method == "GET" && (path == "/health" || path == "/ping") -> Triple(
                            "200 OK", "application/json", pingJson().toByteArray()
                        )
                        method == "POST" && path == "/text" -> handleText(database.value, body, remoteIp)
                        method == "POST" && path == "/offer" -> handleOffer(database.value, body, remoteIp)
                        method == "POST" && path == "/chunk" -> handleChunk(database.value, query, body)
                        method == "POST" && path == "/done" -> handleDone(database.value, query)
                        method == "POST" && path == "/cancel" -> handleCancel(database.value, query)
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
            }
            val (status, contentType, response) = if (!transferId.isNullOrBlank()) {
                val lock = transferLocks[(transferId.hashCode() and Int.MAX_VALUE) % TRANSFER_LOCK_STRIPES]
                synchronized(lock, route)
            } else route()
            keepAlive = keepAlive && running.get() && status.startsWith("2")
            writeResponse(output, status, contentType, response, keepAlive)
            return keepAlive
        }
    }

    private fun handleText(db: SQLiteDatabase, body: ByteArray, remoteIp: String): Triple<String, String, ByteArray> {
        val payload = runCatching { JSONObject(String(body, Charsets.UTF_8)) }.getOrNull()
            ?: return Triple("400 Bad Request", "text/plain", "invalid json".toByteArray())
        val id = payload.optString("id").ifBlank { randomId() }
        val peerId = payload.optString("from_id")
        val peerName = payload.optString("from")
        val text = payload.optString("text")
        val now = System.currentTimeMillis()
        val session = canonicalSession(db, peerId, peerName)
        val inserted = db.inTransaction {
            rememberPeer(db, session, peerId, peerName, remoteIp)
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

    private fun handleOffer(db: SQLiteDatabase, body: ByteArray, remoteIp: String): Triple<String, String, ByteArray> {
        val payload = runCatching { JSONObject(String(body, Charsets.UTF_8)) }.getOrNull()
            ?: return Triple("400 Bad Request", "text/plain", "invalid json".toByteArray())
        val id = payload.optString("id").ifBlank { randomId() }
        if (!isSafeTransferId(id)) {
            return Triple("400 Bad Request", "text/plain", "invalid transfer id".toByteArray())
        }
        val peerId = payload.optString("from_id")
        val peerName = payload.optString("from")
        val name = safeFileName(payload.optString("name").ifBlank { "file" })
        val size = payload.optLong("size", 0L).coerceAtLeast(0L)
        val mime = payload.optString("mime", "application/octet-stream")
        val rawSession = payload.optString("session_key").ifBlank { peerId }
        val session = canonicalSession(db, rawSession, peerName)
        val existing = findTransfer(db, id)
        if (existing?.optString("status") == "done") {
            val sameOffer = existing.optString("direction") == "in" &&
                existing.optString("peerId") == peerId &&
                existing.optString("name") == name &&
                existing.optLong("size", -1L) == size
            if (!sameOffer) {
                return Triple("409 Conflict", "text/plain", "transfer id already completed".toByteArray())
            }
            val completedFile = File(existing.optString("path"))
            if (completedFile.isFile && completedFile.length() == size) {
                val response = JSONObject().put("ok", true).put("resume_from", size).toString()
                return Triple("200 OK", "application/json", response.toByteArray())
            }
        }
        val dir = File(sharedDir, "lan-inbox/${safeSessionKey(session)}").apply { mkdirs() }
        val part = File(dir, "$id.part")
        val version = payload.optInt("ver", 2)
        val requestedResume = payload.optLong("resume_from", 0L)
        val resumeFrom = if (version >= 3 && requestedResume > 0 && part.exists()) {
            part.length().takeIf { it >= requestedResume && it <= size } ?: 0L
        } else 0L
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
            .put("resumable", version >= 3)
        // GUI 轮询同一数据库，传输状态和气泡应同时可见。
        db.inTransaction {
            rememberPeer(db, session, peerId, peerName, remoteIp)
            upsertTransfer(db, transfer)
            upsertFileMessage(db, transfer)
        }
        val response = JSONObject().put("ok", true).put("resume_from", resumeFrom).toString()
        return Triple("200 OK", "application/json", response.toByteArray())
    }

    private fun handleChunk(db: SQLiteDatabase, query: Map<String, String>, body: ByteArray): Triple<String, String, ByteArray> {
        val id = query["id"].orEmpty()
        if (id.isBlank()) return Triple("400 Bad Request", "text/plain", "missing id".toByteArray())
        val offset = query["offset"]?.toLongOrNull() ?: 0L
        val resumable = (query["v"]?.toIntOrNull() ?: 2) >= 3
        val transfer = findTransfer(db, id)
            ?: return Triple("404 Not Found", "text/plain", "unknown transfer".toByteArray())
        if (transfer.optString("direction") != "in" || transfer.optString("status") != "receiving") {
            return Triple("409 Conflict", "text/plain", "transfer is not receiving".toByteArray())
        }
        val path = File(transfer.optString("path"))
        val size = transfer.optLong("size", 0L)
        val oldReceived = transfer.optLong("received", 0L)
        if (body.size > MAX_CHUNK_BYTES) {
            return Triple("413 Payload Too Large", "text/plain", "chunk too large".toByteArray())
        }
        if (!chunkFitsTransfer(size, oldReceived, offset, body.size, resumable)) {
            return Triple("416 Range Not Satisfiable", "text/plain", "invalid chunk range".toByteArray())
        }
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
        val received = if (resumable) {
            (offset + body.size).coerceAtMost(size)
        } else {
            (oldReceived + body.size).coerceAtMost(size)
        }
        transfer.put("received", received)
        // 只推进本次已确认的进度，不覆盖 Rust 主进程并发写入的暂停或取消状态。
        val changed = db.update(
            "lan_transfer",
            ContentValues().apply {
                put("received", received)
                put("updated_at", System.currentTimeMillis())
            },
            "id=? AND direction='in' AND status='receiving' AND received=?",
            arrayOf(id, oldReceived.toString()),
        )
        if (changed != 1) return Triple("409 Conflict", "text/plain", "transfer changed".toByteArray())
        // 节流回写消息行（≥800ms 一次）：GUI 的 2s 轮询据此刷新进度条
        val now = System.currentTimeMillis()
        val last = messageWriteAt[id] ?: 0L
        if (now - last >= 800) {
            runCatching { upsertFileMessage(db, transfer) }.onSuccess { messageWriteAt[id] = now }
        }
        return Triple("200 OK", "application/json", """{"ok":true}""".toByteArray())
    }

    private fun handleDone(db: SQLiteDatabase, query: Map<String, String>): Triple<String, String, ByteArray> {
        val id = query["id"].orEmpty()
        val transfer = findTransfer(db, id)
            ?: return Triple("404 Not Found", "text/plain", "unknown transfer".toByteArray())
        val part = File(transfer.optString("path"))
        val expectedSize = transfer.optLong("size", 0L)
        if (transfer.optString("direction") != "in") {
            return Triple("409 Conflict", "text/plain", "transfer is not receiving".toByteArray())
        }
        if (transfer.optString("status") == "done") {
            return Triple("200 OK", "application/json", """{"ok":true}""".toByteArray())
        }
        if (transfer.optString("status") != "receiving") {
            return Triple("409 Conflict", "text/plain", "transfer is not receiving".toByteArray())
        }
        if (!part.isFile || part.length() != expectedSize || transfer.optLong("received", 0L) != expectedSize) {
            return Triple("409 Conflict", "text/plain", "received file size does not match offer".toByteArray())
        }
        val name = safeFileName(transfer.optString("name").ifBlank { "file" })
        val finalFile = runCatching { commitIncomingFile(part, "${id}_$name") }.getOrElse {
            return Triple("500 Internal Server Error", "text/plain", it.message?.toByteArray() ?: byteArrayOf())
        }
        transfer.put("status", "done")
        transfer.put("path", finalFile.absolutePath)
        transfer.put("received", transfer.optLong("size", 0L))
        // 文件 I/O 在事务之外进行；事务失败保留 .part，让 /done 可以安全重试。
        val shouldNotify = try {
            db.inTransaction {
                val alreadyDone = db.rawQuery("SELECT file_json FROM lan_message WHERE id=?", arrayOf(id)).use { cursor ->
                    cursor.moveToFirst() && runCatching {
                        JSONObject(cursor.getString(0)).optString("status") == "done"
                    }.getOrDefault(false)
                }
                upsertTransfer(db, transfer)
                upsertFileMessage(db, transfer)
                !alreadyDone
            }
        } catch (error: Exception) {
            finalFile.delete()
            throw error
        }
        part.delete()
        messageWriteAt.remove(id)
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

    private fun handleCancel(db: SQLiteDatabase, query: Map<String, String>): Triple<String, String, ByteArray> {
        val id = query["id"].orEmpty()
        val transfer = findTransfer(db, id) ?: return Triple("404 Not Found", "text/plain", "unknown transfer".toByteArray())
        if (transfer.optString("status") == "done") {
            return Triple("200 OK", "application/json", """{"ok":true}""".toByteArray())
        }
        if (transfer.optString("direction") != "in" || transfer.optString("status") !in setOf("receiving", "paused", "cancelled")) {
            return Triple("409 Conflict", "text/plain", "transfer cannot be cancelled".toByteArray())
        }
        transfer.put("status", "cancelled")
        db.inTransaction {
            upsertTransfer(db, transfer)
            upsertFileMessage(db, transfer)
        }
        messageWriteAt.remove(id)
        return Triple("200 OK", "application/json", """{"ok":true}""".toByteArray())
    }

    /** 消息行节流写表（按 transfer id 记录上次回写时间） */
    private val messageWriteAt = java.util.concurrent.ConcurrentHashMap<String, Long>()

    /** 把文件传输当前状态写入 lan_message（不存在则插入），供 GUI 轮询显示进度 */
    private fun upsertFileMessage(db: SQLiteDatabase, transfer: JSONObject) {
        val id = transfer.optString("id")
        if (id.isBlank()) return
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
            val updated = db.update(
                "lan_message",
                ContentValues().apply {
                    put("file_json", transfer.toString())
                    put("session_key", transfer.optString("sessionKey"))
                    put("peer_id", transfer.optString("peerId"))
                    put("peer_name", transfer.optString("peerName"))
                },
                "id=? AND direction='in' AND kind='file'",
                arrayOf(id),
            )
            if (updated != 1) throw SQLiteException("文件消息写入失败")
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
        try {
            ensureTables(db)
            return db
        } catch (error: Exception) {
            db.close()
            throw error
        }
    }

    private fun ensureTables(db: SQLiteDatabase) {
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
    }

    private fun canonicalSession(db: SQLiteDatabase, peerId: String, peerName: String): String {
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
        return if (peerId.isBlank()) "name:$peerName" else peerId
    }

    private fun rememberPeer(db: SQLiteDatabase, session: String, peerId: String, peerName: String, remoteIp: String) {
        if (session.isBlank() || (peerName.isBlank() && remoteIp.isBlank())) return
        val now = System.currentTimeMillis()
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

    private fun upsertTransfer(db: SQLiteDatabase, transfer: JSONObject) {
        val now = System.currentTimeMillis()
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

    private fun findTransfer(db: SQLiteDatabase, id: String): JSONObject? {
        // lan_transfer 不含发送方名称、MIME 或协议能力，从同一条文件消息补全。
        db.rawQuery(
            """SELECT t.*, m.peer_name, m.file_json FROM lan_transfer t
               LEFT JOIN lan_message m ON m.id=t.id AND m.kind='file' AND m.direction=t.direction
               WHERE t.id=?""",
            arrayOf(id),
        ).use { cursor ->
            if (!cursor.moveToFirst()) return null
            val fileJson = cursor.getString(cursor.getColumnIndexOrThrow("file_json"))
            val metadata = if (fileJson.isNullOrBlank()) null else runCatching { JSONObject(fileJson) }.getOrNull()
            val peerName = cursor.getString(cursor.getColumnIndexOrThrow("peer_name")).orEmpty()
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
                put("peerName", metadata?.optString("peerName").orEmpty().ifBlank { peerName })
                put("mime", metadata?.optString("mime").orEmpty().ifBlank { "application/octet-stream" })
                put("resumable", metadata?.optBoolean("resumable", true) ?: true)
            }
        }
    }

    private fun showMessageNotification(title: String, body: String, session: String) {
        if (!LanNotifications.permissionGranted(context)) return
        val deepLink = "jc-shell://transfer?open=${android.net.Uri.encode(session)}"
        LanNotifications.post(context, title, body, deepLink, session.hashCode())
    }

    // 仅在底层套接字实际读取前检查时限，避免逐个请求头字节设置 SO_TIMEOUT。
    private class RequestInput(private val socket: Socket) : FilterInputStream(socket.getInputStream()) {
        private var deadlineNanos = 0L
        private var timeoutMillis = 0

        fun beginRequest() {
            deadlineNanos = System.nanoTime() + MAX_HTTP_REQUEST_MILLIS * 1_000_000
        }

        private fun prepareRead() {
            val remainingMillis = (deadlineNanos - System.nanoTime()) / 1_000_000
            if (remainingMillis <= 0) throw SocketTimeoutException("request timed out")
            val timeout = minOf(HTTP_IDLE_TIMEOUT_MILLIS, remainingMillis.toInt())
            if (timeout != timeoutMillis) {
                socket.soTimeout = timeout
                timeoutMillis = timeout
            }
        }

        override fun read(): Int {
            prepareRead()
            return super.read()
        }

        override fun read(buffer: ByteArray, offset: Int, length: Int): Int {
            prepareRead()
            return super.read(buffer, offset, length)
        }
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
            if (output.size() > 8192) throw IllegalArgumentException("HTTP header line too large")
        }
    }

    private fun writeResponse(
        output: OutputStream,
        status: String,
        contentType: String,
        body: ByteArray,
        keepAlive: Boolean = false,
    ) {
        val headers = buildString {
            append("HTTP/1.1 ").append(status).append("\r\n")
            append("Content-Type: ").append(contentType).append("\r\n")
            append("Content-Length: ").append(body.size).append("\r\n")
            append(if (keepAlive) "Connection: keep-alive\r\n\r\n" else "Connection: close\r\n\r\n")
        }.toByteArray(Charsets.UTF_8)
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

    private fun commitIncomingFile(part: File, requestedName: String): File {
        val parent = part.parentFile ?: throw java.io.IOException("missing destination directory")
        val extensionAt = requestedName.lastIndexOf('.').takeIf { it > 0 } ?: requestedName.length
        val stem = requestedName.substring(0, extensionAt)
        val extension = requestedName.substring(extensionAt)
        for (index in 0 until 10_000) {
            val suffix = if (index == 0) "" else "($index)"
            val candidate = File(parent, "$stem$suffix$extension")
            if (candidate.exists()) continue
            try {
                Os.link(part.absolutePath, candidate.absolutePath)
                return candidate
            } catch (error: ErrnoException) {
                if (error.errno == OsConstants.EEXIST || candidate.exists()) continue
            }
            // Some external filesystems do not support hard links. Reserve the
            // destination atomically before copying so a retry cannot overwrite it.
            if (!candidate.createNewFile()) continue
            try {
                part.inputStream().use { input ->
                    candidate.outputStream().use { output -> input.copyTo(output) }
                }
                return candidate
            } catch (error: Exception) {
                candidate.delete()
                throw error
            }
        }
        throw java.io.IOException("too many files with the same name")
    }

    private fun isSafeTransferId(id: String): Boolean =
        id.isNotEmpty() && id.length <= 64 && id.all { it.isLetterOrDigit() && it.code < 128 || it == '_' || it == '-' }

    private fun chunkFitsTransfer(size: Long, received: Long, offset: Long, length: Int, resumable: Boolean): Boolean {
        if (offset < 0 || length < 0) return false
        val start = if (resumable) offset else received
        if (resumable && offset > received) return false
        val end = start + length.toLong()
        if (end < start || end > size) return false
        return !resumable || offset == received || end == received
    }

    private fun safeFileName(name: String): String =
        name.substringAfterLast('/').substringAfterLast('\\')
            .replace(Regex("[^\\w.\\-]"), "_")
            .ifBlank { "file" }

    private fun safeSessionKey(value: String): String =
        value.replace(Regex("[^A-Za-z0-9._-]"), "_").ifBlank { "unknown" }

    private fun <T> SQLiteDatabase.inTransaction(block: SQLiteDatabase.() -> T): T {
        beginTransactionNonExclusive()
        try {
            val result = block()
            setTransactionSuccessful()
            return result
        } finally {
            endTransaction()
        }
    }
}
