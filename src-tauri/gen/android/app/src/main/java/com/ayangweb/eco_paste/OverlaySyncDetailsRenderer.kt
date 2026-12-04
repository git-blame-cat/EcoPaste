package com.ayangweb.eco_paste

import android.content.Context
import android.content.res.ColorStateList
import android.graphics.Color
import android.graphics.Typeface
import android.os.Handler
import android.util.Log
import android.view.Gravity
import android.view.View
import android.view.animation.AlphaAnimation
import android.view.animation.Animation
import android.widget.FrameLayout
import android.widget.ImageButton
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast
import java.util.concurrent.Future
import java.util.concurrent.ThreadPoolExecutor

/** Renders top sync indicators, LAN/cloud sync detail popovers, and manual reconnect actions. */
internal class OverlaySyncDetailsRenderer(
    private val context: Context,
    private val style: OverlayPanelStyle,
    private val mainHandler: Handler,
    private val queryExecutor: ThreadPoolExecutor,
    private val actionExecutor: ThreadPoolExecutor,
    private val isPanelActive: () -> Boolean,
    private val onOpenCloudRecords: () -> Unit,
) {
    private var syncDetailsContainer: LinearLayout? = null
    private var syncDetailsCard: ScrollView? = null
    private var syncDetailsScrim: View? = null
    private var lanStatusButton: ImageButton? = null
    private var cloudStatusButton: ImageButton? = null
    private var expandedSyncTarget: String? = null
    private var cloudConnectionDetailsOpen = false
    private var syncStatus: OverlaySyncStatus? = null
    private var reconnectInProgress = false
    private var syncStatusGeneration = 0
    private var syncStatusInFlight = false
    private var syncStatusPending = false
    private var syncStatusFuture: Future<*>? = null

    fun isExpanded(): Boolean = expandedSyncTarget != null

    fun createTopSyncButton(target: String, iconRes: Int): ImageButton {
        return ImageButton(context).apply {
            setImageResource(iconRes)
            imageTintList = ColorStateList.valueOf(style.tertiaryTextColor())
            scaleType = ImageView.ScaleType.CENTER_INSIDE
            setPadding(style.dp(8), style.dp(8), style.dp(8), style.dp(8))
            background = null
            contentDescription = if (target == "lan") "局域网同步状态" else "云端同步状态"
            setOnClickListener { toggleSyncDetails(target) }
            if (target == "lan") {
                lanStatusButton = this
            } else {
                cloudStatusButton = this
            }
        }
    }

    fun attachSyncDetailsOverlay(root: FrameLayout, displayWidth: Int) {
        val scrim = View(context).apply {
            visibility = View.GONE
            isClickable = true
            elevation = style.dp(20).toFloat()
            setOnClickListener { closeSyncDetails() }
        }
        syncDetailsScrim = scrim
        root.addView(
            scrim,
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT,
            ).apply {
                topMargin = style.dp(64)
            },
        )

        val detailsContent = LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(style.dp(12), style.dp(12), style.dp(12), style.dp(12))
        }
        syncDetailsContainer = detailsContent
        val detailsCard = ScrollView(context).apply {
            visibility = View.GONE
            isVerticalScrollBarEnabled = false
            clipToOutline = true
            elevation = style.dp(24).toFloat()
            background = style.borderedRoundedBackground(
                style.cardColor(),
                style.borderColor(),
                style.dp(12).toFloat(),
            )
            addView(
                detailsContent,
                FrameLayout.LayoutParams(
                    FrameLayout.LayoutParams.MATCH_PARENT,
                    FrameLayout.LayoutParams.WRAP_CONTENT,
                ),
            )
        }
        syncDetailsCard = detailsCard
        val detailsRightMargin = style.dp(52)
        val detailsWidth = minOf(style.dp(288), displayWidth - detailsRightMargin - style.dp(12))
        root.addView(
            detailsCard,
            FrameLayout.LayoutParams(
                detailsWidth,
                FrameLayout.LayoutParams.WRAP_CONTENT,
                Gravity.TOP or Gravity.END,
            ).apply {
                topMargin = style.dp(64)
                rightMargin = detailsRightMargin
                bottomMargin = style.dp(8)
            },
        )
    }

    fun requestSyncStatus() {
        if (!isPanelActive()) return
        syncStatusPending = true
        if (syncStatusInFlight) return
        syncStatusPending = false
        syncStatusInFlight = true
        val generation = ++syncStatusGeneration
        syncStatusFuture = queryExecutor.submit {
            val json = try {
                EcoPasteBridge.loadOverlaySyncStatusJson()
            } catch (error: Throwable) {
                Log.e(OVERLAY_PANEL_TAG, "load overlay sync status failed: ${error.message}", error)
                "{}"
            }
            mainHandler.post {
                if (!isPanelActive() || generation != syncStatusGeneration) return@post
                syncStatus = parseOverlaySyncStatus(json)
                renderTopSyncStatus()
                renderSyncDetails()
                syncStatusInFlight = false
                if (syncStatusPending) requestSyncStatus()
            }
        }
    }

    fun closeSyncDetails() {
        if (expandedSyncTarget == null) return
        expandedSyncTarget = null
        cloudConnectionDetailsOpen = false
        renderTopSyncStatus()
        renderSyncDetails()
    }

    fun resetState() {
        syncStatusGeneration += 1
        syncStatusInFlight = false
        syncStatusPending = false
        syncStatusFuture?.cancel(false)
        syncStatusFuture = null
        syncDetailsContainer = null
        syncDetailsCard = null
        syncDetailsScrim = null
        lanStatusButton?.clearAnimation()
        cloudStatusButton?.clearAnimation()
        lanStatusButton = null
        cloudStatusButton = null
        expandedSyncTarget = null
        cloudConnectionDetailsOpen = false
        syncStatus = null
    }

    private fun toggleSyncDetails(target: String) {
        expandedSyncTarget = if (expandedSyncTarget == target) null else target
        if (expandedSyncTarget != "cloud") cloudConnectionDetailsOpen = false
        renderTopSyncStatus()
        renderSyncDetails()
    }

    private fun renderTopSyncStatus() {
        val status = syncStatus
        renderTopSyncButton(
            lanStatusButton,
            "lan",
            status?.lanState,
            "局域网同步",
        )
        renderTopSyncButton(
            cloudStatusButton,
            "cloud",
            status?.cloudState,
            "云端同步",
        )
    }

    private fun renderTopSyncButton(
        button: ImageButton?,
        target: String,
        state: String?,
        label: String,
    ) {
        button ?: return
        button.imageTintList = ColorStateList.valueOf(syncStateColor(state))
        button.contentDescription = "$label，${syncStateLabel(state)}"
        button.background = if (expandedSyncTarget == target) {
            style.roundedBackground(style.selectedFillColor(), style.dp(18).toFloat())
        } else {
            null
        }
        button.clearAnimation()
        if (state == "connecting") {
            button.startAnimation(AlphaAnimation(0.45f, 1f).apply {
                duration = 700L
                repeatCount = Animation.INFINITE
                repeatMode = Animation.REVERSE
            })
        }
    }

    private fun renderSyncDetails() {
        val container = syncDetailsContainer ?: return
        val card = syncDetailsCard ?: return
        val target = expandedSyncTarget
        if (target == null) {
            container.removeAllViews()
            card.visibility = View.GONE
            syncDetailsScrim?.visibility = View.GONE
            return
        }

        syncDetailsScrim?.apply {
            visibility = View.VISIBLE
            bringToFront()
        }
        card.visibility = View.VISIBLE
        card.bringToFront()
        container.removeAllViews()
        val status = syncStatus
        val state = if (target == "lan") status?.lanState else status?.cloudState
        container.addView(createSyncDetailsHeader(target, state, status))

        if (target == "lan") {
            renderLanSyncDetails(container, status)
        } else {
            renderCloudSyncDetails(container, status)
        }
        card.scrollTo(0, 0)
    }

    private fun createSyncDetailsHeader(
        target: String,
        state: String?,
        status: OverlaySyncStatus?,
    ): View {
        val iconRes = if (target == "lan") R.drawable.ic_sync_lan else R.drawable.ic_sync_cloud
        return LinearLayout(context).apply {
            gravity = Gravity.CENTER_VERTICAL
            orientation = LinearLayout.HORIZONTAL
            setPadding(0, 0, 0, style.dp(10))
            addView(ImageView(context).apply {
                setImageResource(iconRes)
                imageTintList = ColorStateList.valueOf(syncStateColor(state))
                scaleType = ImageView.ScaleType.CENTER_INSIDE
            }, LinearLayout.LayoutParams(style.dp(20), style.dp(20)).apply {
                marginEnd = style.dp(8)
            })
            addView(TextView(context).apply {
                text = if (target == "lan") "局域网" else "云端"
                textSize = 14f
                typeface = Typeface.DEFAULT_BOLD
                setTextColor(style.primaryTextColor())
            })
            addView(TextView(context).apply {
                text = syncStateLabel(state)
                textSize = 11f
                setTextColor(syncStateColor(state))
            }, LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT,
            ).apply {
                marginStart = style.dp(8)
            })

            addView(View(context), LinearLayout.LayoutParams(0, 1, 1f))
            if (target == "lan" && status?.lanEnabled == true) {
                addView(reconnectButton("重新连接全部设备") { reconnectPeer(null) })
            } else if (target == "cloud" && status?.cloudEnabled == true) {
                addView(reconnectButton("重新连接云端") { reconnectCloud() })
            }
        }
    }

    private fun renderLanSyncDetails(
        container: LinearLayout,
        status: OverlaySyncStatus?,
    ) {
        val peers = status?.peers.orEmpty()
        if (peers.isEmpty()) {
            container.addView(emptySyncDetails("暂无已配对设备"))
            return
        }

        peers.forEach { peer ->
            container.addView(
                createLanPeerCard(peer, status?.lanEnabled == true),
                LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT,
                    LinearLayout.LayoutParams.WRAP_CONTENT,
                ).apply {
                    bottomMargin = style.dp(8)
                },
            )
        }
    }

    private fun createLanPeerCard(peer: OverlayPeerStatus, lanEnabled: Boolean): View {
        val isOnline = peer.state == "online"
        val address = if (isOnline) {
            peer.connectedAddress
        } else {
            peer.directAddresses.firstOrNull().orEmpty()
        }
        val transport = transportLabel(peer.transport)

        return LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(style.dp(10), style.dp(9), style.dp(8), style.dp(9))
            background = style.roundedBackground(style.subtleFillColor(), style.dp(10).toFloat())

            addView(LinearLayout(context).apply {
                gravity = Gravity.CENTER_VERTICAL
                orientation = LinearLayout.HORIZONTAL
                addView(TextView(context).apply {
                    text = peer.deviceName
                    textSize = 12f
                    maxLines = 1
                    typeface = Typeface.DEFAULT_BOLD
                    setTextColor(style.primaryTextColor())
                }, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))
                addView(TextView(context).apply {
                    text = syncStateLabel(peer.state)
                    textSize = 10f
                    setTextColor(syncStateColor(peer.state))
                })
                if (lanEnabled) {
                    addView(
                        reconnectButton("重新连接 ${peer.deviceName}") {
                            reconnectPeer(peer.deviceId)
                        },
                    )
                }
            })

            val platformAndTransport = listOf(peer.platform, transport)
                .filter { it.isNotBlank() }
                .joinToString(" · ")
            if (platformAndTransport.isNotBlank()) {
                addView(detailLine(platformAndTransport))
            }
            if (address.isNotBlank()) {
                addView(detailLine(address, monospace = true))
            }
            if (peer.lastSeenAt.isNotBlank()) {
                addView(detailLine("最近在线：${formatSyncTimestamp(peer.lastSeenAt)}"))
            }
            if (peer.lastError.isNotBlank()) {
                addView(errorDetails(peer.lastError))
            }
        }
    }

    private fun renderCloudSyncDetails(
        container: LinearLayout,
        status: OverlaySyncStatus?,
    ) {
        if (status?.cloudEnabled != true) {
            container.addView(emptySyncDetails("云端同步未启用"))
            return
        }

        container.addView(
            createInfoRow(
                "Hub 版本",
                status.cloudServerVersion.ifBlank { "版本未知" },
                emphasize = status.cloudServerVersion.isNotBlank(),
            ),
        )
        container.addView(
            createInfoRow(
                "连接方式",
                if (status.cloudConnectedAddress.isBlank()) {
                    "尚未连接"
                } else {
                    transportLabel(status.cloudTransport).ifBlank { "未知" }
                },
            ),
        )
        if (status.cloudConnectedAddress.isNotBlank()) {
            container.addView(
                createInfoRow(
                    "当前路径",
                    status.cloudConnectedAddress,
                    monospace = true,
                ),
            )
        }
        if (status.cloudLastSuccessAt.isNotBlank()) {
            container.addView(
                createInfoRow(
                    "最近成功",
                    formatSyncTimestamp(status.cloudLastSuccessAt),
                ),
            )
        }
        container.addView(
            createInfoRow(
                "待同步",
                if (status.pendingEvents > 0) "${status.pendingEvents} 条" else "无",
                warning = status.pendingEvents > 0,
            ),
        )

        if (status.cloudError.isNotBlank()) {
            container.addView(errorDetails(status.cloudError))
        }
        if (status.cloudNextRetryAt.isNotBlank()) {
            container.addView(
                createInfoRow(
                    "下次重试",
                    formatSyncTimestamp(status.cloudNextRetryAt),
                ),
            )
        }

        val hasConnectionDetails = status.cloudEndpointId.isNotBlank() ||
            status.cloudDirectAddresses.isNotEmpty() ||
            status.cloudRelayUrls.isNotEmpty()
        if (hasConnectionDetails) {
            container.addView(createConnectionDetailsToggle())
            if (cloudConnectionDetailsOpen) {
                container.addView(createCloudConnectionDetails(status))
            }
        }

        container.addView(
            createCloudRecordsButton(status.cloudEndpointId.isNotBlank()),
            LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                style.dp(36),
            ).apply {
                topMargin = style.dp(10)
            },
        )
    }

    private fun detailLine(value: String, monospace: Boolean = false): TextView {
        return TextView(context).apply {
            text = value
            textSize = if (monospace) 10f else 11f
            setTextColor(style.secondaryTextColor())
            setPadding(0, style.dp(3), 0, 0)
            if (monospace) typeface = Typeface.MONOSPACE
        }
    }

    private fun createInfoRow(
        label: String,
        value: String,
        emphasize: Boolean = false,
        monospace: Boolean = false,
        warning: Boolean = false,
    ): View {
        return LinearLayout(context).apply {
            gravity = Gravity.TOP
            orientation = LinearLayout.HORIZONTAL
            setPadding(0, style.dp(5), 0, style.dp(5))
            addView(TextView(context).apply {
                text = label
                textSize = 11f
                setTextColor(style.secondaryTextColor())
            }, LinearLayout.LayoutParams(style.dp(68), LinearLayout.LayoutParams.WRAP_CONTENT))
            addView(TextView(context).apply {
                text = value
                textSize = if (monospace) 10f else 11f
                gravity = Gravity.END
                setTextColor(
                    when {
                        warning -> syncStateColor("degraded")
                        emphasize -> style.primaryTextColor()
                        else -> style.secondaryTextColor()
                    },
                )
                if (emphasize) typeface = Typeface.DEFAULT_BOLD
                if (monospace) typeface = Typeface.MONOSPACE
            }, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))
        }
    }

    private fun emptySyncDetails(value: String): View {
        return TextView(context).apply {
            text = value
            textSize = 11f
            gravity = Gravity.CENTER
            setTextColor(style.secondaryTextColor())
            setPadding(style.dp(8), style.dp(18), style.dp(8), style.dp(18))
            background = style.roundedBackground(style.subtleFillColor(), style.dp(10).toFloat())
        }
    }

    private fun errorDetails(value: String): View {
        return TextView(context).apply {
            text = value
            textSize = 10f
            setTextColor(syncStateColor("error"))
            setPadding(style.dp(8), style.dp(7), style.dp(8), style.dp(7))
            background = style.roundedBackground(style.errorFillColor(), style.dp(8).toFloat())
        }.also {
            it.layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT,
            ).apply {
                topMargin = style.dp(6)
            }
        }
    }

    private fun createConnectionDetailsToggle(): View {
        return LinearLayout(context).apply {
            gravity = Gravity.CENTER_VERTICAL
            orientation = LinearLayout.HORIZONTAL
            setPadding(0, style.dp(8), 0, style.dp(4))
            isClickable = true
            contentDescription = if (cloudConnectionDetailsOpen) "收起连接详情" else "展开连接详情"
            addView(TextView(context).apply {
                text = "连接详情"
                textSize = 11f
                setTextColor(style.primaryTextColor())
            }, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))
            addView(ImageView(context).apply {
                setImageResource(R.drawable.ic_chevron_right)
                imageTintList = ColorStateList.valueOf(style.secondaryTextColor())
                rotation = if (cloudConnectionDetailsOpen) 90f else 0f
            }, LinearLayout.LayoutParams(style.dp(16), style.dp(16)))
            setOnClickListener {
                cloudConnectionDetailsOpen = !cloudConnectionDetailsOpen
                renderSyncDetails()
            }
        }
    }

    private fun createCloudConnectionDetails(status: OverlaySyncStatus): View {
        return LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(style.dp(9), style.dp(8), style.dp(9), style.dp(8))
            background = style.roundedBackground(style.subtleFillColor(), style.dp(9).toFloat())

            if (status.cloudEndpointId.isNotBlank()) {
                addView(technicalDetail("Endpoint ID", status.cloudEndpointId))
            }
            status.cloudDirectAddresses.forEach { address ->
                addView(technicalDetail("直连地址", address))
            }
            status.cloudRelayUrls.forEach { address ->
                addView(technicalDetail("Relay", address))
            }
        }
    }

    private fun technicalDetail(label: String, value: String): View {
        return LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            addView(TextView(context).apply {
                text = label
                textSize = 9f
                setTextColor(style.tertiaryTextColor())
            })
            addView(TextView(context).apply {
                text = value
                textSize = 9f
                typeface = Typeface.MONOSPACE
                setTextColor(style.secondaryTextColor())
            })
        }.also {
            it.layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT,
            ).apply {
                bottomMargin = style.dp(6)
            }
        }
    }

    private fun createCloudRecordsButton(enabled: Boolean): View {
        return LinearLayout(context).apply {
            gravity = Gravity.CENTER
            orientation = LinearLayout.HORIZONTAL
            isEnabled = enabled
            alpha = if (enabled) 1f else 0.45f
            background = style.borderedRoundedBackground(
                style.subtleFillColor(),
                style.borderColor(),
                style.dp(9).toFloat(),
            )
            addView(ImageView(context).apply {
                setImageResource(R.drawable.ic_cloud_download)
                imageTintList = ColorStateList.valueOf(Color.rgb(22, 119, 255))
                scaleType = ImageView.ScaleType.CENTER_INSIDE
            }, LinearLayout.LayoutParams(style.dp(16), style.dp(16)).apply {
                marginEnd = style.dp(6)
            })
            addView(TextView(context).apply {
                text = "查看云端记录"
                textSize = 11f
                typeface = Typeface.DEFAULT_BOLD
                setTextColor(Color.rgb(22, 119, 255))
            })
            setOnClickListener {
                if (enabled) {
                    closeSyncDetails()
                    onOpenCloudRecords()
                }
            }
        }
    }

    private fun reconnectButton(label: String, reconnect: () -> Unit): ImageButton {
        return ImageButton(context).apply {
            setImageResource(R.drawable.ic_sync_refresh)
            imageTintList = ColorStateList.valueOf(style.secondaryTextColor())
            scaleType = ImageView.ScaleType.CENTER_INSIDE
            background = null
            contentDescription = label
            setPadding(style.dp(7), style.dp(7), style.dp(7), style.dp(7))
            setOnClickListener { reconnect() }
            layoutParams = LinearLayout.LayoutParams(style.dp(32), style.dp(32))
        }
    }

    private fun reconnectPeer(deviceId: String?) {
        if (reconnectInProgress) return
        reconnectInProgress = true
        Toast.makeText(context, "正在重新连接", Toast.LENGTH_SHORT).show()
        actionExecutor.submit {
            val succeeded = try {
                EcoPasteBridge.reconnectOverlayPeer(deviceId.orEmpty())
            } catch (error: Throwable) {
                Log.w(OVERLAY_PANEL_TAG, "reconnect overlay peer failed: ${error.message}")
                false
            }
            mainHandler.post {
                reconnectInProgress = false
                if (!isPanelActive()) return@post
                requestSyncStatus()
                if (!succeeded) {
                    Toast.makeText(context, "重新连接失败", Toast.LENGTH_SHORT).show()
                }
            }
        }
    }

    private fun reconnectCloud() {
        if (reconnectInProgress) return
        reconnectInProgress = true
        Toast.makeText(context, "正在重新连接云端", Toast.LENGTH_SHORT).show()
        actionExecutor.submit {
            val succeeded = try {
                EcoPasteBridge.reconnectOverlayCloud()
            } catch (error: Throwable) {
                Log.w(OVERLAY_PANEL_TAG, "reconnect overlay cloud failed: ${error.message}")
                false
            }
            mainHandler.post {
                reconnectInProgress = false
                if (!isPanelActive()) return@post
                requestSyncStatus()
                if (!succeeded) {
                    Toast.makeText(context, "重新连接云端失败", Toast.LENGTH_SHORT).show()
                }
            }
        }
    }
}
