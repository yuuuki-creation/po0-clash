package io.github.yuuukicreation.po0clash.ui

import android.graphics.RenderEffect
import android.graphics.RuntimeShader
import android.os.Build
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.spring
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asComposeRenderEffect
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

// Android 13+ AGSL shader adding subtle iOS 26 Liquid Glass edge refraction and top specular rim.
private const val LIQUID_GLASS_AGSL = """
uniform shader content;
uniform float2 resolution;
uniform float darkMode;

half4 main(float2 coord) {
    float2 uv = coord / max(resolution, float2(1.0, 1.0));
    float edge = min(min(uv.x, 1.0 - uv.x), min(uv.y, 1.0 - uv.y));
    float refractAmt = smoothstep(0.18, 0.0, edge) * 2.5;
    float2 offset = (uv - 0.5) * refractAmt;
    half4 base = content.eval(coord - offset);
    float topHighlight = smoothstep(0.28, 0.0, uv.y) * (darkMode > 0.5 ? 0.10 : 0.22);
    return half4(clamp(base.rgb + half3(topHighlight), 0.0, 1.0), base.a);
}
"""

@Composable
fun LiquidGlassCapsule(
    modifier: Modifier = Modifier,
    darkTheme: Boolean = false,
    content: @Composable BoxScope.() -> Unit,
) {
    val fill = if (darkTheme) Color(0xCC1C1C1E) else Color(0xDDF7F7F9)
    val rimTop = if (darkTheme) Color.White.copy(alpha = 0.22f) else Color.White.copy(alpha = 0.90f)
    val rimBottom = if (darkTheme) Color.White.copy(alpha = 0.06f) else Color.Black.copy(alpha = 0.08f)

    val shader = remember {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            runCatching { RuntimeShader(LIQUID_GLASS_AGSL) }.getOrNull()
        } else {
            null
        }
    }

    Surface(
        modifier = modifier.graphicsLayer {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU && shader != null && size.width > 0f && size.height > 0f) {
                shader.setFloatUniform("resolution", size.width, size.height)
                shader.setFloatUniform("darkMode", if (darkTheme) 1f else 0f)
                renderEffect = RenderEffect.createRuntimeShaderEffect(shader, "content").asComposeRenderEffect()
            }
        },
        shape = CircleShape,
        color = fill,
        border = BorderStroke(
            width = 0.75.dp,
            brush = Brush.verticalGradient(listOf(rimTop, rimBottom)),
        ),
        shadowElevation = 14.dp,
    ) {
        Box(
            modifier = Modifier.drawWithContent {
                drawContent()
                drawRect(
                    brush = Brush.verticalGradient(
                        0f to Color.White.copy(alpha = if (darkTheme) 0.08f else 0.25f),
                        0.45f to Color.Transparent,
                    ),
                )
            },
            content = content,
        )
    }
}

@Composable
fun IosGroupedSection(
    title: String? = null,
    modifier: Modifier = Modifier,
    content: @Composable ColumnScope.() -> Unit,
) {
    Column(modifier = modifier.fillMaxWidth()) {
        if (!title.isNullOrEmpty()) {
            Text(
                text = title,
                fontSize = 13.sp,
                color = palette.ink2,
                modifier = Modifier.padding(start = 16.dp, bottom = 6.dp, top = 12.dp),
            )
        }
        Surface(
            modifier = Modifier.fillMaxWidth(),
            shape = RoundedCornerShape(16.dp),
            color = palette.card,
            border = BorderStroke(0.5.dp, palette.line.copy(alpha = 0.6f)),
        ) {
            Column(content = content)
        }
    }
}

@Composable
fun IosSegmentedControl(
    items: List<String>,
    selectedIndex: Int,
    onSelect: (Int) -> Unit,
    modifier: Modifier = Modifier,
) {
    Surface(
        modifier = modifier.fillMaxWidth().height(36.dp),
        shape = CircleShape,
        color = palette.block,
    ) {
        Row(Modifier.padding(3.dp), verticalAlignment = Alignment.CenterVertically) {
            items.forEachIndexed { idx, label ->
                val active = idx == selectedIndex
                Box(
                    modifier = Modifier
                        .weight(1f)
                        .height(30.dp)
                        .clip(CircleShape)
                        .background(if (active) palette.card else Color.Transparent)
                        .clickable { onSelect(idx) },
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        text = label,
                        fontSize = 13.sp,
                        fontWeight = if (active) FontWeight.SemiBold else FontWeight.Medium,
                        color = if (active) palette.ink else palette.ink2,
                    )
                }
            }
        }
    }
}

@Composable
fun IosCapsuleToggle(
    checked: Boolean,
    onCheckedChange: (Boolean) -> Unit,
    modifier: Modifier = Modifier,
) {
    val trackColor by animateColorAsState(
        if (checked) Color(0xFF34C759) else Color(0x33787880),
        label = "iosToggleTrack",
    )
    val thumbOffset: Dp by animateDpAsState(
        if (checked) 22.dp else 2.dp,
        spring(dampingRatio = 0.8f, stiffness = 500f),
        label = "iosToggleThumb",
    )
    Box(
        modifier = modifier
            .size(width = 50.dp, height = 30.dp)
            .clip(CircleShape)
            .background(trackColor)
            .clickable { onCheckedChange(!checked) },
        contentAlignment = Alignment.CenterStart,
    ) {
        Box(
            modifier = Modifier
                .offset(x = thumbOffset)
                .size(26.dp)
                .clip(CircleShape)
                .background(Color.White),
        )
    }
}

@Composable
fun IosRowDivider() {
    HorizontalDivider(
        modifier = Modifier.padding(start = 16.dp),
        thickness = 0.5.dp,
        color = palette.line.copy(alpha = 0.5f),
    )
}
