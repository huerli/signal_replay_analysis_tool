// WebGL2 track renderer with Canvas 2D overlays and a software fallback.
import { SIGNAL_ASPECT_COLORS, SIGNAL_ASPECT_LABELS } from './fields.js';

const invoke = (cmd, args) => window.__TAURI__.core.invoke(cmd, args);

const SIGNAL_MAX_SCALE = 0.42;
const SIGNAL_FIT_SCALE = 0.25;
const MAP_BASE_COLOR = '#5578b6';
const TRACK_BASE_COLOR = '#85a0d9';
const SWITCH_INDICATOR_LENGTH = 7.0;
const SWITCH_INDICATOR_WIDTH = 2.8;
const SWITCH_INDICATOR_MIN_SCALE = 0.3;
const SWITCH_INDICATOR_FULL_SIZE_ZOOM = 1200.0;
const MOUSE_WHEEL_ZOOM_STEP = 1.18;
const PLAYBACK_INTERVAL_MS = 800;
const SEEK_INTERVAL_MS = 100;
const MAP_RENDER_INTERVAL_MS = 1000 / 30;
const FLASHING_ASPECTS = new Set([7, 8, 9, 10, 11]);

function hexToRgba(hex) {
  const clean = hex.replace('#', '');
  const r = parseInt(clean.slice(0, 2), 16) / 255;
  const g = parseInt(clean.slice(2, 4), 16) / 255;
  const b = parseInt(clean.slice(4, 6), 16) / 255;
  return [r, g, b, 1.0];
}

function signalIconScale(zoomPercent) {
  return Math.min(SIGNAL_MAX_SCALE, SIGNAL_FIT_SCALE * Math.sqrt(Math.max(0, zoomPercent) / 100));
}

function switchIndicatorScale(zoomPercent) {
  if (zoomPercent <= 0) return 1.0;
  return Math.max(
    SWITCH_INDICATOR_MIN_SCALE,
    Math.min(1.0, zoomPercent / SWITCH_INDICATOR_FULL_SIZE_ZOOM)
  );
}

function graphLabelPointSize(baseSize, category) {
  if (category === 50) return baseSize + 3.0;
  if (category === 96) return baseSize + 1.0;
  return baseSize;
}

function signalVector(feature) {
  const angle = feature.angle + (feature.posi_side === 2 ? 270.0 : 90.0);
  const rad = (angle * Math.PI) / 180.0;
  return [Math.cos(rad), Math.sin(rad)];
}

function signalLocalPoint(feature, x, y) {
  if (feature.posi_side === 2) x = 66.0 - x;
  x -= feature.posi_side === 1 ? 0.0 : 66.0;
  y -= 64.0;
  const [vx, vy] = signalVector(feature);
  return [x * vx - y * vy, x * vy + y * vx];
}

function signalHeadOffset(feature) {
  return signalLocalPoint(feature, feature.install_type === 1 ? 46.0 : 26.0, 20.0);
}

function switchStatePoints(vectors, state, length = SWITCH_INDICATOR_LENGTH) {
  if (!vectors || !vectors.length) {
    return [
      [-length, 0],
      [0, 0],
      [length, 0],
    ];
  }
  if (vectors.length === 1) {
    const [vx, vy] = vectors[0];
    return [
      [0, 0],
      [vx * length, vy * length],
    ];
  }
  if (vectors.length === 2) {
    return [
      [vectors[0][0] * length, vectors[0][1] * length],
      [0, 0],
      [vectors[1][0] * length, vectors[1][1] * length],
    ];
  }
  let bestI = 0;
  let bestJ = 1;
  let minDot = Infinity;
  for (let i = 0; i < vectors.length; i++) {
    for (let j = i + 1; j < vectors.length; j++) {
      const d = vectors[i][0] * vectors[j][0] + vectors[i][1] * vectors[j][1];
      if (d < minDot) {
        minDot = d;
        bestI = i;
        bestJ = j;
      }
    }
  }
  const straight = [vectors[bestI], vectors[bestJ]];
  let branch = vectors[0];
  let bestBranchScore = -Infinity;
  for (let i = 0; i < vectors.length; i++) {
    if (i === bestI || i === bestJ) continue;
    const v = vectors[i];
    const score = Math.min(
      Math.abs(v[0] * straight[0][0] + v[1] * straight[0][1]),
      Math.abs(v[0] * straight[1][0] + v[1] * straight[1][1])
    );
    if (score > bestBranchScore) {
      bestBranchScore = score;
      branch = v;
    }
  }
  const d0 = straight[0][0] * branch[0] + straight[0][1] * branch[1];
  const d1 = straight[1][0] * branch[0] + straight[1][1] * branch[1];
  const common = d0 <= d1 ? straight[0] : straight[1];
  const normal = common === straight[0] ? straight[1] : straight[0];
  const selected = state === 2 ? normal : branch;
  return [
    [common[0] * length, common[1] * length],
    [0, 0],
    [selected[0] * length, selected[1] * length],
  ];
}

// ============================================================================
// WebGL2 Screen-Space Thick Polyline Batcher (Cosmetic width, 0 CPU cost on pan/zoom)
// ============================================================================
const VS_SRC = `#version 300 es
precision highp float;
layout(location = 0) in vec2 a_p0;
layout(location = 1) in vec2 a_p1;
layout(location = 2) in vec2 a_corner; // x: 0 or 1 (endpoint), y: -1 or +1 (side)
layout(location = 3) in float a_halfWidth;
layout(location = 4) in vec4 a_color;

uniform vec2 u_pan;
uniform float u_scale;
uniform vec2 u_viewport;

out vec4 v_color;

void main() {
  vec2 s0 = a_p0 * u_scale + u_pan;
  vec2 s1 = a_p1 * u_scale + u_pan;
  vec2 dir = s1 - s0;
  float len = length(dir);
  vec2 unit = len > 0.0001 ? dir / len : vec2(1.0, 0.0);
  vec2 normal = vec2(-unit.y, unit.x);
  vec2 base = mix(s0, s1, a_corner.x);
  vec2 cap = unit * (a_corner.x * 2.0 - 1.0) * (a_halfWidth * 0.5);
  vec2 pos = base + normal * (a_corner.y * a_halfWidth) + cap;
  vec2 ndc = vec2(
    (pos.x / u_viewport.x) * 2.0 - 1.0,
    1.0 - (pos.y / u_viewport.y) * 2.0
  );
  gl_Position = vec4(ndc, 0.0, 1.0);
  v_color = a_color;
}
`;

const FS_SRC = `#version 300 es
precision mediump float;
in vec4 v_color;
out vec4 outColor;
void main() {
  outColor = v_color;
}
`;

class WebGLLineRenderer {
  constructor(canvas, softwareRendering) {
    this.canvas = canvas;
    this.ready = false;
    if (softwareRendering) return;
    this.gl = canvas.getContext('webgl2', {
      antialias: true,
      alpha: false,
      desynchronized: true,
      powerPreference: 'high-performance',
    });
    if (!this.gl) return;
    this.initProgram();
  }

  initProgram() {
    const gl = this.gl;
    const compile = (type, src) => {
      const s = gl.createShader(type);
      gl.shaderSource(s, src);
      gl.compileShader(s);
      if (!gl.getShaderParameter(s, gl.COMPILE_STATUS)) {
        gl.deleteShader(s);
        return null;
      }
      return s;
    };
    const vs = compile(gl.VERTEX_SHADER, VS_SRC);
    const fs = compile(gl.FRAGMENT_SHADER, FS_SRC);
    if (!vs || !fs) return;
    const prog = gl.createProgram();
    gl.attachShader(prog, vs);
    gl.attachShader(prog, fs);
    gl.linkProgram(prog);
    if (!gl.getProgramParameter(prog, gl.LINK_STATUS)) return;

    this.program = prog;
    this.uPan = gl.getUniformLocation(prog, 'u_pan');
    this.uScale = gl.getUniformLocation(prog, 'u_scale');
    this.uViewport = gl.getUniformLocation(prog, 'u_viewport');

    this.staticBatch = this.createBatch();
    this.configuredTrackBatch = this.createBatch();
    this.cutoutBatch = this.createBatch();
    this.dynamicBatch = this.createBatch();
    this.ready = true;
  }

  createBatch() {
    const gl = this.gl;
    const vao = gl.createVertexArray();
    const vbo = gl.createBuffer();
    gl.bindVertexArray(vao);
    gl.bindBuffer(gl.ARRAY_BUFFER, vbo);
    // Stride = 11 floats = 44 bytes: p0(2), p1(2), corner(2), halfWidth(1), color(4)
    const stride = 11 * 4;
    gl.enableVertexAttribArray(0);
    gl.vertexAttribPointer(0, 2, gl.FLOAT, false, stride, 0);
    gl.enableVertexAttribArray(1);
    gl.vertexAttribPointer(1, 2, gl.FLOAT, false, stride, 8);
    gl.enableVertexAttribArray(2);
    gl.vertexAttribPointer(2, 2, gl.FLOAT, false, stride, 16);
    gl.enableVertexAttribArray(3);
    gl.vertexAttribPointer(3, 1, gl.FLOAT, false, stride, 24);
    gl.enableVertexAttribArray(4);
    gl.vertexAttribPointer(4, 4, gl.FLOAT, false, stride, 28);
    gl.bindVertexArray(null);
    return { vao, vbo, vertexCount: 0 };
  }

  uploadSegments(batch, segments) {
    if (!this.ready) return;
    const gl = this.gl;
    // Each segment -> 6 vertices (2 triangles) * 11 floats
    const data = new Float32Array(segments.length * 6 * 11);
    const corners = [
      [0, -1],
      [0, 1],
      [1, 1],
      [0, -1],
      [1, 1],
      [1, -1],
    ];
    let o = 0;
    for (let i = 0; i < segments.length; i++) {
      const seg = segments[i];
      const hw = seg.w * 0.5;
      const [r, g, b, a] = seg.c;
      for (let k = 0; k < 6; k++) {
        data[o++] = seg.x0;
        data[o++] = seg.y0;
        data[o++] = seg.x1;
        data[o++] = seg.y1;
        data[o++] = corners[k][0];
        data[o++] = corners[k][1];
        data[o++] = hw;
        data[o++] = r;
        data[o++] = g;
        data[o++] = b;
        data[o++] = a;
      }
    }
    gl.bindBuffer(gl.ARRAY_BUFFER, batch.vbo);
    gl.bufferData(gl.ARRAY_BUFFER, data, gl.STATIC_DRAW);
    batch.vertexCount = segments.length * 6;
  }

  render(width, height, dpr, panX, panY, scale, showConfiguredTracks) {
    if (!this.ready) return;
    const gl = this.gl;
    const pw = Math.max(1, Math.round(width * dpr));
    const ph = Math.max(1, Math.round(height * dpr));
    if (this.canvas.width !== pw || this.canvas.height !== ph) {
      this.canvas.width = pw;
      this.canvas.height = ph;
    }
    gl.viewport(0, 0, pw, ph);
    gl.clearColor(0, 0, 0, 1);
    gl.clear(gl.COLOR_BUFFER_BIT);
    gl.useProgram(this.program);
    gl.uniform2f(this.uPan, panX * dpr, panY * dpr);
    gl.uniform1f(this.uScale, scale * dpr);
    gl.uniform2f(this.uViewport, pw, ph);

    const draw = (batch) => {
      if (batch.vertexCount <= 0) return;
      gl.bindVertexArray(batch.vao);
      gl.drawArrays(gl.TRIANGLES, 0, batch.vertexCount);
    };

    draw(this.staticBatch);
    if (showConfiguredTracks) draw(this.configuredTrackBatch);
    draw(this.cutoutBatch);
    draw(this.dynamicBatch);
    gl.bindVertexArray(null);
  }
}

export class StationMapController {
  constructor(callbacks, { softwareRendering = false } = {}) {
    this.callbacks = callbacks || {};
    this.mapData = null;
    this.timeline = null;
    this.featureByCode = new Map();
    this.switchPathsByCode = new Map();
    this.configuredTrackSet = new Set();

    // Normalized origin (center of bounds) for jitter-free WebGL f32 precision
    this.originX = 0;
    this.originY = 0;
    this.sceneBounds = null; // [minX, minY, maxX, maxY] in world coords

    // Camera transform: screenX = (worldX - originX) * scale + panX
    this.scale = 1.0;
    this.stationFitScale = 1.0;
    this.panX = 0;
    this.panY = 0;

    // Appearance options
    this.mapTextSize = 8.0;
    this.detailLabelZoomThreshold = 1500.0;

    // Replay state
    this.stationMode = false;
    this.currentStationFrame = null;
    this.stationIndex = 0;
    this.seekTimer = null;
    this.requestedStationIndex = null;

    this.currentRouteRow = null;
    this.currentRouteFrame = null;
    this.playback = null;
    this.frameBusy = false;
    this.pendingFrame = null;
    this.frameVersion = 0;

    this.locatedFeature = null;
    this.routeBounds = null;

    this.flashTimer = null;
    this.lastRenderTime = -Infinity;
    this.renderTimer = null;
    this.visible = false;

    // Cached arrays for 2D fallback / overlay
    this.staticSegments = [];
    this.configuredSegments = [];
    this.cutoutSegments = [];
    this.dynamicSegments = [];
    this.overlayItems = {
      insulations: [],
      bumpers: [],
      signals: [],
      switches: [],
      labels: [],
    };

    this.rafId = null;
    this.isDragging = false;
    this.dragLastX = 0;
    this.dragLastY = 0;

    this.bindDom();
    this.glRenderer = new WebGLLineRenderer(this.glCanvas, softwareRendering);
    this.ctx2d = this.overlayCanvas.getContext('2d');
    this.bindInteractions();
  }

  bindDom() {
    const $ = (id) => document.getElementById(id);
    this.titleEl = $('mapTitle');
    this.zoomEl = $('zoomIndicator');
    this.beforeBtn = $('mapBeforeBtn');
    this.fullBtn = $('mapFullBtn');
    this.afterBtn = $('mapAfterBtn');
    this.playBtn = $('mapPlayBtn');
    this.stationPlayBtn = $('mapStationPlayBtn');
    this.fitRouteBtn = $('mapFitRouteBtn');
    this.fitStationBtn = $('mapFitStationBtn');
    this.locationNoticeEl = $('mapLocationNotice');
    this.viewportEl = $('mapViewport');
    this.glCanvas = $('mapGlCanvas');
    this.overlayCanvas = $('mapOverlayCanvas');
    this.flashCanvas = document.createElement('canvas');
    this.flashCanvas.className = 'map-canvas overlay';
    this.flashCanvas.setAttribute('aria-hidden', 'true');
    this.flashCanvas.classList.add('flash-off');
    this.overlayCanvas.after(this.flashCanvas);
    this.flashContext = this.flashCanvas.getContext('2d');
    this.emptyHintEl = $('mapEmptyHint');
    this.tooltipEl = $('mapTooltip');
    this.detailPanelEl = $('signalDetailPanel');
    this.detailTimeEl = $('signalDetailTime');
    this.detailViewEl = $('signalDetailView');
    this.sliderEl = $('stationSlider');
    this.sliderIndexEl = $('sliderIndex');
    this.sliderTimeEl = $('sliderTime');
    this.infoEl = $('mapInfo');
  }

  bindInteractions() {
    // Resize observer for crisp HiDPI rendering
    const ro = new ResizeObserver(() => this.resize());
    ro.observe(this.viewportEl);

    // Left-button drag pan
    this.viewportEl.addEventListener('mousedown', (e) => {
      if (e.button !== 0 || !this.mapData) return;
      this.isDragging = true;
      this.dragLastX = e.clientX;
      this.dragLastY = e.clientY;
      this.viewportEl.classList.add('dragging');
      this.tooltipEl.classList.add('hidden');
    });

    window.addEventListener('mousemove', (e) => {
      if (!this.isDragging) return;
      const dx = e.clientX - this.dragLastX;
      const dy = e.clientY - this.dragLastY;
      this.dragLastX = e.clientX;
      this.dragLastY = e.clientY;
      this.panX += dx;
      this.panY += dy;
      this.scheduleRender();
    });

    window.addEventListener('mouseup', () => {
      if (!this.isDragging) return;
      this.isDragging = false;
      this.viewportEl.classList.remove('dragging');
    });

    // Double-click resets to full station view
    this.viewportEl.addEventListener('dblclick', () => {
      if (this.mapData) this.fitStation();
    });

    // Cursor-anchored smooth wheel / trackpad zoom
    this.viewportEl.addEventListener(
      'wheel',
      (e) => {
        if (!this.mapData) return;
        e.preventDefault();
        const rect = this.viewportEl.getBoundingClientRect();
        const mx = e.clientX - rect.left;
        const my = e.clientY - rect.top;

        // Normalize mouse wheel vs trackpad pixel scrolling
        let delta = -e.deltaY;
        if (e.deltaMode === 1) delta *= 40;
        const clamped = Math.max(-180, Math.min(180, delta));
        const factor = Math.pow(MOUSE_WHEEL_ZOOM_STEP, clamped / 60);
        const minScale = this.stationFitScale * 0.2;
        const maxScale = Math.max(500000, this.stationFitScale * 200);
        const nextScale = Math.max(minScale, Math.min(maxScale, this.scale * factor));
        const ratio = nextScale / this.scale;

        // Keep exact world point under cursor fixed
        this.panX = mx - (mx - this.panX) * ratio;
        this.panY = my - (my - this.panY) * ratio;
        this.scale = nextScale;
        this.updateZoomIndicator();
        this.scheduleRender();
      },
      { passive: false }
    );

    // Lightweight hover hit-test for tooltips
    let hoverTimer = null;
    this.viewportEl.addEventListener('mousemove', (e) => {
      if (this.isDragging || !this.mapData) return;
      clearTimeout(hoverTimer);
      const rect = this.viewportEl.getBoundingClientRect();
      const mx = e.clientX - rect.left;
      const my = e.clientY - rect.top;
      hoverTimer = setTimeout(() => this.updateHoverTooltip(mx, my), 45);
    });
    this.viewportEl.addEventListener('mouseleave', () => {
      clearTimeout(hoverTimer);
      this.tooltipEl.classList.add('hidden');
    });

    // Toolbar buttons
    this.fitStationBtn.onclick = () => this.fitStation();
    this.fitRouteBtn.onclick = () => this.fitRoute();
    this.beforeBtn.onclick = () => this.navigatePhase('before');
    this.fullBtn.onclick = () => this.navigatePhase('full');
    this.afterBtn.onclick = () => this.navigatePhase('after');
    this.playBtn.onclick = () => this.toggleRoutePlayback();
    this.stationPlayBtn.onclick = () => this.toggleStationPlayback();

    // Timeline slider
    this.sliderEl.addEventListener('input', () => this.queueStationSeek());
    this.sliderEl.addEventListener('change', () => {
      if (this.seekTimer === null) return;
      clearTimeout(this.seekTimer);
      this.seekTimer = null;
      this.seekStationFrame(this.requestedStationIndex);
    });
    document.addEventListener('visibilitychange', () => {
      if (document.hidden) this.pauseMap();
      else if (this.visible) this.scheduleRender();
    });
  }

  setTextOptions(textSize, zoomThreshold) {
    this.mapTextSize = Math.max(1.0, Number(textSize) || 8.0);
    this.detailLabelZoomThreshold = Math.max(1.0, Number(zoomThreshold) || 1500.0);
    this.scheduleRender();
  }

  resize() {
    const rect = this.viewportEl.getBoundingClientRect();
    if (!rect.width || !rect.height) return;
    const w = Math.max(1, Math.floor(rect.width));
    const h = Math.max(1, Math.floor(rect.height));
    const dpr = window.devicePixelRatio || 1;
    for (const canvas of [this.overlayCanvas, this.flashCanvas]) {
      if (canvas.width !== Math.round(w * dpr) || canvas.height !== Math.round(h * dpr)) {
        canvas.width = Math.round(w * dpr);
        canvas.height = Math.round(h * dpr);
      }
    }
    this.scheduleRender();
  }

  loadStation(mapData, timeline, initialFrame) {
    this.stopRoutePlayback();
    this.stopStationPlayback(true);
    this.mapData = mapData;
    this.timeline = timeline;
    this.locatedFeature = null;
    this.currentRouteRow = null;
    this.currentRouteFrame = null;
    this.routeBounds = null;
    this.locationNoticeEl.classList.add('hidden');
    this.emptyHintEl.classList.add('hidden');

    this.featureByCode.clear();
    this.switchPathsByCode.clear();
    this.configuredTrackSet = new Set(timeline?.configured_tracks || []);

    const [minX, minY, maxX, maxY] = mapData.bounds;
    const pad = Math.max(maxX - minX, maxY - minY, 0.001) * 0.04;
    this.sceneBounds = [minX - pad, minY - pad, maxX + pad, maxY + pad];
    this.originX = (minX + maxX) * 0.5;
    this.originY = (minY + maxY) * 0.5;

    // Build static WebGL batches & 2D overlay indices ONCE
    const staticSegs = [];
    const cfgTrackSegs = [];
    const cutoutSegs = [];
    const insulations = [];
    const bumpers = [];
    const signals = [];
    const switches = [];
    const labels = [];

    const pushPolyline = (arr, parts, hexColor, width) => {
      const c = hexToRgba(hexColor);
      for (const part of parts) {
        for (let i = 0; i + 1 < part.length; i++) {
          arr.push({
            x0: part[i][0] - this.originX,
            y0: part[i][1] - this.originY,
            x1: part[i + 1][0] - this.originX,
            y1: part[i + 1][1] - this.originY,
            w: width,
            c,
            hex: hexColor,
          });
        }
      }
    };

    for (const f of mapData.features) {
      if (f.feature_type !== '标签') {
        this.featureByCode.set(f.code, f);
      }
      if (f.feature_type === '轨道') {
        pushPolyline(
          staticSegs,
          f.parts,
          f.is_surveying ? TRACK_BASE_COLOR : '#cccccc',
          2.0
        );
      } else if (f.feature_type === '轨道电路') {
        if (this.configuredTrackSet.has(f.code)) {
          pushPolyline(cfgTrackSegs, f.parts, TRACK_BASE_COLOR, 2.0);
        }
      } else if (f.feature_type === '道岔股道') {
        pushPolyline(cutoutSegs, f.parts, '#000000', 5.0);
        const list = this.switchPathsByCode.get(f.source_code) || [];
        list.push(f);
        this.switchPathsByCode.set(f.source_code, list);
      } else if (f.feature_type === '绝缘节') {
        if (f.category !== 2 && f.parts[0]?.[0]) {
          insulations.push({
            f,
            rx: f.parts[0][0][0] - this.originX,
            ry: f.parts[0][0][1] - this.originY,
          });
        }
      } else if (f.feature_type === '土挡') {
        if (f.parts[0]?.[0]) {
          bumpers.push({
            f,
            rx: f.parts[0][0][0] - this.originX,
            ry: f.parts[0][0][1] - this.originY,
          });
        }
      } else if (f.feature_type === '信号机') {
        if (f.parts[0]?.[0]) {
          signals.push({
            f,
            rx: f.parts[0][0][0] - this.originX,
            ry: f.parts[0][0][1] - this.originY,
            p0: signalLocalPoint(f, 4, 0),
            p1: signalLocalPoint(f, 4, 40),
            p2: signalLocalPoint(f, 6, 20),
            p3: signalLocalPoint(f, 26, 20),
            b0: signalLocalPoint(f, 4, 40),
            b1: signalLocalPoint(f, 4, 64),
            head: signalHeadOffset(f),
          });
        }
      } else if (f.feature_type === '道岔') {
        if (f.parts[0]?.[0]) {
          const rx = f.parts[0][0][0] - this.originX;
          const ry = f.parts[0][0][1] - this.originY;
          switches.push({ f, rx, ry });
          if (f.name) {
            labels.push({
              name: f.name,
              code: f.code,
              category: 2,
              rx,
              ry,
              isSwitch: true,
            });
          }
        }
      } else if (f.feature_type === '标签') {
        if (f.parts[0]?.[0] && f.name) {
          labels.push({
            name: f.name,
            code: f.code,
            category: f.category,
            rx: f.parts[0][0][0] - this.originX,
            ry: f.parts[0][0][1] - this.originY,
            isSwitch: false,
          });
        }
      }
    }

    this.staticSegments = staticSegs;
    this.configuredSegments = cfgTrackSegs;
    this.cutoutSegments = cutoutSegs;
    this.dynamicSegments = [];
    this.overlayItems = { insulations, bumpers, signals, switches, labels };

    this.glRenderer.uploadSegments(this.glRenderer.staticBatch, staticSegs);
    this.glRenderer.uploadSegments(this.glRenderer.configuredTrackBatch, cfgTrackSegs);
    this.glRenderer.uploadSegments(this.glRenderer.cutoutBatch, cutoutSegs);
    this.glRenderer.uploadSegments(this.glRenderer.dynamicBatch, []);

    this.titleEl.textContent = `${mapData.station_name}  ·  ${mapData.station_code}（整站）`;

    const frameCount = timeline?.frame_count || 0;
    const hasFrames = frameCount > 0;
    this.stationPlayBtn.disabled = !hasFrames;
    this.sliderEl.disabled = !hasFrames;
    this.sliderEl.min = '0';
    this.sliderEl.max = String(Math.max(0, frameCount - 1));
    this.sliderEl.value = String(timeline?.initial_index || 0);
    this.updateSliderLabels(timeline?.initial_index || 0);

    const countsText = Object.entries(mapData.counts || {})
      .map(([k, v]) => `${k}${v}`)
      .join('、');
    this.infoEl.textContent = `已载入：${countsText}；码位股道加粗 ${timeline?.configured_track_count || 0} 条。可滚轮缩放、按住鼠标左键拖动。`;

    this.resize();
    this.fitStation();
    if (initialFrame) {
      this.stationIndex = initialFrame.index;
    }
  }

  updateSliderLabels(index) {
    const times = this.timeline?.times || [];
    if (!times.length) {
      this.sliderIndexEl.textContent = '0/0';
      this.sliderTimeEl.textContent = '尚无变化时间点';
      return;
    }
    const clamped = Math.max(0, Math.min(index, times.length - 1));
    this.sliderEl.value = String(clamped);
    this.sliderIndexEl.textContent = `${clamped + 1}/${times.length}`;
    this.sliderTimeEl.textContent = times[clamped];
  }

  fitBounds(bounds, extraPadRatio = 0) {
    if (!bounds) return;
    const rect = this.viewportEl.getBoundingClientRect();
    const w = Math.max(100, rect.width);
    const h = Math.max(100, rect.height);
    let [minX, minY, maxX, maxY] = bounds;
    if (extraPadRatio > 0) {
      const span = Math.max(maxX - minX, maxY - minY, 0.001);
      const pad = span * extraPadRatio;
      minX -= pad;
      minY -= pad;
      maxX += pad;
      maxY += pad;
    }
    const bw = Math.max(maxX - minX, 0.0001);
    const bh = Math.max(maxY - minY, 0.0001);
    const scale = Math.min((w - 24) / bw, (h - 24) / bh);
    const cx = (minX + maxX) * 0.5 - this.originX;
    const cy = (minY + maxY) * 0.5 - this.originY;
    this.scale = scale;
    this.panX = w * 0.5 - cx * scale;
    this.panY = h * 0.5 - cy * scale;
    this.updateZoomIndicator();
    this.scheduleRender();
  }

  fitStation() {
    if (!this.sceneBounds) return;
    this.fitBounds(this.sceneBounds, 0);
    this.stationFitScale = this.scale;
    this.updateZoomIndicator();
    this.scheduleRender();
  }

  fitRoute() {
    if (!this.routeBounds || !this.sceneBounds) return;
    const [s0, s1, s2, s3] = this.sceneBounds;
    const stationSpan = Math.max(s2 - s0, s3 - s1, 0.0001);
    const [r0, r1, r2, r3] = this.routeBounds;
    const pad = Math.max(r2 - r0, r3 - r1, stationSpan / 200) * 0.25;
    this.fitBounds([r0 - pad, r1 - pad, r2 + pad, r3 + pad], 0);
  }

  refitActive() {
    if (!this.mapData) return;
    if (this.routeBounds && !this.stationMode) {
      this.fitRoute();
    } else {
      this.fitStation();
    }
  }

  zoomPercent() {
    if (!this.stationFitScale) return 100;
    return (this.scale / this.stationFitScale) * 100;
  }

  updateZoomIndicator() {
    const zp = Math.round(this.zoomPercent());
    this.zoomEl.textContent = `缩放 ${zp}%`;
  }

  // ---- Station Full Replay ----
  enterStationMode(framePayload) {
    this.stopRoutePlayback();
    this.stationMode = true;
    this.currentRouteFrame = null;
    this.locatedFeature = null;
    this.routeBounds = null;
    this.fitRouteBtn.disabled = true;
    this.locationNoticeEl.classList.add('hidden');
    this.applyStationFrame(framePayload);
    this.fitStation();
  }

  applyStationFrame(frame) {
    if (!frame) return;
    this.currentStationFrame = frame;
    this.stationIndex = frame.index;
    this.titleEl.textContent = frame.title;
    this.infoEl.textContent = frame.info_text;
    this.detailPanelEl.classList.remove('hidden');
    this.detailTimeEl.textContent = frame.detail_header;
    const prevDetailTop = this.detailViewEl.scrollTop;
    const prevDetailLeft = this.detailViewEl.scrollLeft;
    this.detailViewEl.textContent = frame.detail_text;
    if (prevDetailTop) this.detailViewEl.scrollTop = prevDetailTop;
    if (prevDetailLeft) this.detailViewEl.scrollLeft = prevDetailLeft;
    this.updateSliderLabels(frame.index);

    this.beforeBtn.disabled = frame.index <= 0;
    this.fullBtn.disabled = false;
    this.afterBtn.disabled = frame.index >= frame.total - 1;
    this.beforeBtn.classList.remove('checked');
    this.fullBtn.classList.add('checked');
    this.afterBtn.classList.remove('checked');

    this.rebuildDynamicGpuBatch();
    this.scheduleRender();
  }

  setVisible(visible) {
    if (this.visible === visible) return;
    this.visible = visible;
    if (visible) this.scheduleRender();
    else this.pauseMap();
  }

  pauseMap() {
    this.stopRoutePlayback();
    this.stopStationPlayback();
    if (this.stationMode && this.currentStationFrame) {
      this.updateSliderLabels(this.stationIndex);
    }
    this.stopFlashing();
    clearTimeout(this.renderTimer);
    this.renderTimer = null;
    if (this.rafId !== null) cancelAnimationFrame(this.rafId);
    this.rafId = null;
  }

  cancelFrameRequest() {
    this.frameVersion++;
    this.pendingFrame?.resolve(false);
    this.pendingFrame = null;
    clearTimeout(this.seekTimer);
    this.seekTimer = null;
  }

  // One Rust request at a time. While it runs, retain only the newest destination.
  requestFrame(command, args, apply) {
    this.pendingFrame?.resolve(false);
    const version = ++this.frameVersion;
    return new Promise(resolve => {
      this.pendingFrame = { command, args, apply, version, resolve };
      this.loadPendingFrame();
    });
  }

  async loadPendingFrame() {
    if (this.frameBusy || !this.pendingFrame) return;
    const { command, args, apply, version, resolve } = this.pendingFrame;
    this.pendingFrame = null;
    this.frameBusy = true;
    let applied = false;
    try {
      const payload = await invoke(command, args);
      if (payload && version === this.frameVersion && this.visible && !document.hidden) {
        applied = apply(payload) !== false;
      }
    } catch (error) {
      if (version === this.frameVersion) this.infoEl.textContent = `回放帧读取失败：${error}`;
    } finally {
      this.frameBusy = false;
      resolve(applied);
      this.loadPendingFrame();
    }
  }

  queueStationSeek() {
    const index = Number(this.sliderEl.value);
    if (this.playback) {
      this.stopRoutePlayback();
      this.stopStationPlayback();
    }
    this.requestedStationIndex = index;
    this.updateSliderLabels(index);
    if (this.seekTimer !== null) return;
    this.cancelFrameRequest();
    this.seekTimer = setTimeout(() => {
      this.seekTimer = null;
      this.seekStationFrame(this.requestedStationIndex);
    }, SEEK_INTERVAL_MS);
  }

  loadStationFrame(index, fit = false) {
    return this.requestFrame('get_station_frame', { index }, frame => {
      this.applyStationFrame(frame);
      if (fit) this.fitStation();
    });
  }

  prepareStationReplay() {
    const entering = !this.stationMode;
    this.stationMode = true;
    this.currentRouteFrame = null;
    this.locatedFeature = null;
    this.routeBounds = null;
    this.fitRouteBtn.disabled = true;
    this.locationNoticeEl.classList.add('hidden');
    return entering;
  }

  seekStationFrame(index) {
    this.stopRoutePlayback();
    this.stopStationPlayback();
    const entering = this.prepareStationReplay();
    return this.loadStationFrame(index, entering || !this.currentStationFrame);
  }

  toggleStationPlayback() {
    if (this.playback?.mode === 'station') {
      this.stopStationPlayback();
      return;
    }
    const count = this.timeline?.frame_count || 0;
    if (!count) return;
    this.stopRoutePlayback();
    this.cancelFrameRequest();
    const entering = this.prepareStationReplay();
    const restart = entering || !this.currentStationFrame || this.stationIndex >= count - 1;
    this.stationPlayBtn.textContent = 'Ⅱ 暂停全站回放';
    this.stationPlayBtn.classList.add('checked');
    this.startPlayback('station', async () => {
      if (this.stationIndex + 1 >= count) {
        this.infoEl.textContent += '　全站设备回放已结束';
        return false;
      }
      return this.loadStationFrame(this.stationIndex + 1);
    }, restart ? () => this.loadStationFrame(0, entering) : null);
  }

  startPlayback(mode, step, firstStep) {
    const playback = { mode, timer: null };
    this.playback = playback;
    const run = async action => {
      if (this.playback !== playback) return;
      const advanced = await action();
      if (this.playback !== playback) return;
      if (advanced) {
        playback.timer = setTimeout(() => run(step), PLAYBACK_INTERVAL_MS);
      } else if (mode === 'station') {
        this.stopStationPlayback();
      } else {
        this.stopRoutePlayback();
      }
    };
    if (firstStep) run(firstStep);
    else playback.timer = setTimeout(() => run(step), PLAYBACK_INTERVAL_MS);
  }

  stopPlayback(mode) {
    if (this.playback?.mode !== mode) return;
    clearTimeout(this.playback.timer);
    this.playback = null;
  }

  stopStationPlayback(exitMode = false) {
    this.stopPlayback('station');
    this.cancelFrameRequest();
    this.stationPlayBtn.textContent = '▶ 全站设备回放';
    this.stationPlayBtn.classList.remove('checked');
    if (exitMode) {
      this.stationMode = false;
      this.currentStationFrame = null;
      this.detailPanelEl.classList.add('hidden');
      this.detailViewEl.textContent = '';
      this.detailTimeEl.textContent = '等待全站回放';
      this.rebuildDynamicGpuBatch();
      this.scheduleRender();
    }
  }

  // ---- Route Replay ----
  async highlightRoute(row) {
    if (!this.mapData) return;
    this.stopRoutePlayback();
    this.stopStationPlayback(true);
    this.locatedFeature = null;
    this.locationNoticeEl.classList.add('hidden');
    this.currentRouteRow = { ...row };
    await this.showRoutePhase('full', '');
  }

  showRoutePhase(phase, currentTime) {
    if (!this.currentRouteRow) return;
    return this.requestFrame('get_route_frame', {
      row: this.currentRouteRow,
      phase,
      currentTime: currentTime || '',
    }, res => this.applyRouteFrame(res, phase));
  }

  applyRouteFrame(res, phase) {
    if (res.boundary_alert) {
      this.callbacks.showModal?.(
        phase === 'before' ? '已到进路开始' : '已到进路结束',
        res.boundary_alert
      );
      return false;
    }
    this.currentRouteFrame = res;
    this.titleEl.textContent = res.title;
    this.infoEl.textContent = res.info_text;
    this.routeBounds = res.route_bounds || null;
    this.fitRouteBtn.disabled = !this.routeBounds;

    this.beforeBtn.disabled = false;
    this.fullBtn.disabled = false;
    this.afterBtn.disabled = false;
    this.fullBtn.classList.toggle('checked', res.display_time === res.reference_time);
    this.beforeBtn.classList.remove('checked');
    this.afterBtn.classList.remove('checked');
    this.playBtn.disabled = !res.can_autoplay;

    this.rebuildDynamicGpuBatch();
    if (phase === 'full' && this.routeBounds) {
      this.fitRoute();
    } else {
      this.scheduleRender();
    }
  }

  async navigatePhase(phase) {
    this.stopRoutePlayback();
    if (this.stationMode) {
      this.stopStationPlayback(false);
      const total = this.timeline?.frame_count || 0;
      if (!total) return;
      let next = this.stationIndex;
      if (phase === 'before') next = Math.max(0, next - 1);
      else if (phase === 'after') next = Math.min(total - 1, next + 1);
      return this.loadStationFrame(next);
    }
    this.stopStationPlayback(true);
    await this.showRoutePhase(phase, this.currentRouteFrame?.display_time || '');
  }

  toggleRoutePlayback() {
    if (this.playback?.mode === 'route') {
      this.stopRoutePlayback();
      return;
    }
    if (!this.currentRouteRow) return;
    this.stopStationPlayback(true);
    const restart = !this.currentRouteFrame?.has_next;
    this.playBtn.textContent = 'Ⅱ 暂停播放';
    this.playBtn.classList.add('checked');
    this.startPlayback('route', () => {
      if (!this.currentRouteFrame?.has_next) {
        this.infoEl.textContent += '　自动播放已到进路中止';
        return false;
      }
      return this.showRoutePhase('after', this.currentRouteFrame.display_time);
    }, restart ? () => this.showRoutePhase('full', '') : null);
  }

  stopRoutePlayback() {
    this.stopPlayback('route');
    this.cancelFrameRequest();
    this.playBtn.textContent = '▶ 自动播放';
    this.playBtn.classList.remove('checked');
  }

  // ---- Locate Anomaly / Element Feature ----
  highlightFeature(code, name, featureType, stationCode) {
    if (!this.mapData) return false;
    this.stopRoutePlayback();
    this.stopStationPlayback(true);
    this.currentRouteFrame = null;
    this.locatedFeature = null;

    let feature = null;
    for (const c of String(code || '').split(',')) {
      const k = c.trim().split('=')[0];
      const cand = this.featureByCode.get(k);
      if (cand && (!featureType || cand.feature_type === featureType)) {
        feature = cand;
        break;
      }
    }
    const reqName = String(name || '').trim();
    if (!feature && reqName) {
      const candidates = [reqName];
      for (const suf of ['-L列车', 'L列车', '-列车', '列车', '(L)', '（L）']) {
        if (reqName.endsWith(suf)) {
          const s = reqName.slice(0, -suf.length).replace(/[- ]+$/, '');
          if (s) candidates.push(s);
        }
      }
      const norm = new Set(candidates.map((s) => s.toLowerCase()));
      const reqYard = String(stationCode || '').trim().slice(0, 9);
      for (const f of this.featureByCode.values()) {
        if (featureType && f.feature_type !== featureType) continue;
        if (reqYard && !f.code.startsWith(reqYard)) continue;
        if (norm.has(f.name.trim().toLowerCase())) {
          feature = f;
          break;
        }
      }
    }

    if (!feature || !feature.parts?.length || !feature.parts[0]?.length) {
      const label = reqName || code || '未命名设备';
      const yard = stationCode ? `（场码 ${stationCode}）` : '';
      const msg = `无法定位：${featureType || '要素'} ${label}${yard}。该异常表示 .map 中没有对应对象，因此不存在可展示的地图坐标。`;
      this.locationNoticeEl.textContent = '⚠ ' + msg;
      this.locationNoticeEl.className = 'location-notice warn';
      this.infoEl.textContent = msg;
      this.fitStation();
      return false;
    }

    this.locatedFeature = feature;
    const pts = feature.parts.flat();
    let minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
    for (const [x, y] of pts) {
      if (x < minX) minX = x;
      if (y < minY) minY = y;
      if (x > maxX) maxX = x;
      if (y > maxY) maxY = y;
    }
    const anchor = pts[Math.floor(pts.length / 2)];
    this.routeBounds = [minX, minY, maxX, maxY];
    this.fitRouteBtn.disabled = false;

    const okMsg = `已定位异常要素：${feature.feature_type} ${feature.name || '未命名'}　${feature.code}`;
    this.locationNoticeEl.textContent = '⌖ ' + okMsg;
    this.locationNoticeEl.className = 'location-notice ok';
    this.infoEl.textContent = okMsg + '；橙色线条及十字标记为目标位置';

    this.rebuildDynamicGpuBatch();

    // Focus with surrounding context (matching feature_focus_rect in signal_route_map.py)
    const [s0, s1, s2, s3] = this.sceneBounds;
    const rect = this.viewportEl.getBoundingClientRect();
    const aspect = Math.max(0.1, rect.width / Math.max(1, rect.height));
    let fw = Math.max((maxX - minX) * 1.8, (s2 - s0) * 0.08);
    let fh = Math.max((maxY - minY) * 1.8, (s3 - s1) * 0.12);
    if (fw / fh < aspect) fw = fh * aspect;
    else fh = fw / aspect;
    const cx = (minX + maxX) * 0.5 || anchor[0];
    const cy = (minY + maxY) * 0.5 || anchor[1];
    this.fitBounds([cx - fw * 0.5, cy - fh * 0.5, cx + fw * 0.5, cy + fh * 0.5], 0);
    return true;
  }

  // ---- Dynamic GPU Batch Builder (runs ONLY on frame/route change, NOT on pan/zoom!) ----
  rebuildDynamicGpuBatch() {
    const segs = [];
    const pushPoly = (parts, hex, width) => {
      const c = hexToRgba(hex);
      for (const part of parts) {
        for (let i = 0; i + 1 < part.length; i++) {
          segs.push({
            x0: part[i][0] - this.originX,
            y0: part[i][1] - this.originY,
            x1: part[i + 1][0] - this.originX,
            y1: part[i + 1][1] - this.originY,
            w: width,
            c,
            hex,
          });
        }
      }
    };

    const swColors = { 2: '#99ff33', 3: '#ffa500', 4: '#000000', [-1]: '#808080' };

    if (this.stationMode && this.currentStationFrame) {
      const f = this.currentStationFrame;
      // 1. Track light bands (white/gray first, then red on top)
      for (const pass of [2, 4, 1]) {
        const hex = pass === 1 ? '#ff0000' : pass === 2 ? '#ffffff' : '#808080';
        for (const [code, val] of Object.entries(f.tracks || {})) {
          if (val !== pass) continue;
          const feat = this.featureByCode.get(code);
          if (feat) pushPoly(feat.parts, hex, 4.0);
        }
      }
      // 2. Native turnout geometry legs on top
      for (const [code, val] of Object.entries(f.switches || {})) {
        const hex = swColors[val];
        if (!hex) continue;
        const legs = this.switchPathsByCode.get(code);
        if (!legs || !legs.length) continue;
        const targetLoc = val === -1 || val === 2 ? '2' : '3';
        for (const leg of legs) {
          if (leg.location === '1' || leg.location === targetLoc) {
            pushPoly(leg.parts, hex, 4.0);
          }
        }
      }
    } else if (this.currentRouteFrame) {
      const rf = this.currentRouteFrame;
      const sorted = [...(rf.track_overlays || [])].sort((a, b) => a.z - b.z);
      for (const ov of sorted) {
        const feat = this.featureByCode.get(ov.code);
        if (feat) pushPoly(feat.parts, ov.color, ov.width);
      }
      for (const pt of rf.point_overlays || []) {
        if (pt.feature_type === '道岔' && [2, 3, 4].includes(pt.switch_state)) {
          const legs = this.switchPathsByCode.get(pt.code);
          if (legs && legs.length) {
            const targetLoc = pt.switch_state === 2 ? '2' : '3';
            for (const leg of legs) {
              if (leg.location === '1' || leg.location === targetLoc) {
                pushPoly(leg.parts, swColors[pt.switch_state], 4.0);
              }
            }
          }
        }
      }
    } else if (this.locatedFeature) {
      const lf = this.locatedFeature;
      if (lf.feature_type === '轨道' || lf.feature_type === '轨道电路') {
        pushPoly(lf.parts, '#ff922b', 7.0);
      }
    }

    this.dynamicSegments = segs;
    this.glRenderer.uploadSegments(this.glRenderer.dynamicBatch, segs);
  }

  stopFlashing() {
    clearInterval(this.flashTimer);
    this.flashTimer = null;
    this.flashCanvas.classList.add('flash-off');
  }

  updateFlashing(active) {
    if (!active) {
      this.stopFlashing();
    } else if (this.flashTimer === null) {
      this.flashCanvas.classList.remove('flash-off');
      this.flashTimer = setInterval(() => {
        this.flashCanvas.classList.toggle('flash-off');
      }, 500);
    }
  }

  // Limit redraws during pan and zoom, always drawing the most recent view.
  scheduleRender() {
    if (!this.visible || document.hidden || this.rafId !== null || this.renderTimer !== null) return;
    const render = () => {
      this.renderTimer = null;
      this.rafId = requestAnimationFrame(now => {
        this.rafId = null;
        this.lastRenderTime = now;
        this.renderNow();
      });
    };
    const wait = this.lastRenderTime + MAP_RENDER_INTERVAL_MS - performance.now();
    if (wait > 0) this.renderTimer = setTimeout(render, wait);
    else render();
  }

  renderNow() {
    const rect = this.viewportEl.getBoundingClientRect();
    if (!rect.width || !rect.height) return;
    const w = Math.max(1, Math.floor(rect.width));
    const h = Math.max(1, Math.floor(rect.height));
    const dpr = window.devicePixelRatio || 1;

    // 1. WebGL2 GPU Line Pass (< 0.2ms!)
    const showCfg = !this.stationMode;
    if (this.glRenderer.ready) {
      this.glRenderer.render(w, h, dpr, this.panX, this.panY, this.scale, showCfg);
    }

    // 2. High-DPI Frustum-Culled 2D Overlay Pass
    const ctx = this.ctx2d;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    if (this.glRenderer.ready) {
      ctx.clearRect(0, 0, w, h);
    } else {
      ctx.fillStyle = '#000000';
      ctx.fillRect(0, 0, w, h);
      this.drawFallbackLines2D(ctx, w, h, showCfg);
    }

    const flash = this.flashContext;
    if (flash) {
      flash.setTransform(dpr, 0, 0, dpr, 0, 0);
      flash.clearRect(0, 0, w, h);
    }
    if (!this.mapData) {
      this.stopFlashing();
      return;
    }

    const panX = this.panX;
    const panY = this.panY;
    const scale = this.scale;
    const zp = this.zoomPercent();
    const sigScale = signalIconScale(zp);
    const swScale = switchIndicatorScale(zp);
    const showDetailLabels = zp >= this.detailLabelZoomThreshold;

    const toX = (rx) => rx * scale + panX;
    const toY = (ry) => ry * scale + panY;

    // 2a. Insulations (culled)
    ctx.strokeStyle = '#ffbb00';
    ctx.fillStyle = '#000000';
    ctx.lineWidth = 1.2;
    for (const item of this.overlayItems.insulations) {
      const sx = toX(item.rx);
      const sy = toY(item.ry);
      if (sx < -6 || sx > w + 6 || sy < -6 || sy > h + 6) continue;
      ctx.beginPath();
      ctx.arc(sx, sy, 1.05, 0, Math.PI * 2);
      ctx.fill();
      ctx.stroke();
    }

    // 2b. Bumpers (culled)
    ctx.strokeStyle = MAP_BASE_COLOR;
    ctx.lineWidth = 2.0;
    ctx.lineCap = 'round';
    for (const item of this.overlayItems.bumpers) {
      const sx = toX(item.rx);
      const sy = toY(item.ry);
      if (sx < -20 || sx > w + 20 || sy < -20 || sy > h + 20) continue;
      ctx.save();
      ctx.translate(sx, sy);
      ctx.rotate((item.f.angle * Math.PI) / 180);
      ctx.scale(0.5, 0.5);
      ctx.beginPath();
      ctx.moveTo(0, -18);
      ctx.lineTo(13, -18);
      ctx.moveTo(2, -18);
      ctx.lineTo(2, 16);
      ctx.moveTo(0, 16);
      ctx.lineTo(13, 16);
      ctx.stroke();
      ctx.restore();
    }

    // 2c. Non-native fallback switch indicators (when t_switch_loc absent)
    const activeSwitches = this.stationMode
      ? this.currentStationFrame?.switches || {}
      : null;
    const swColors = { 2: '#99ff33', 3: '#ffa500', 4: '#000000', [-1]: '#808080' };
    if (activeSwitches) {
      ctx.lineCap = 'round';
      ctx.lineJoin = 'round';
      for (const item of this.overlayItems.switches) {
        const st = activeSwitches[item.f.code];
        if (st === undefined) continue;
        if (this.switchPathsByCode.has(item.f.code)) continue; // Drawn by GPU
        const sx = toX(item.rx);
        const sy = toY(item.ry);
        if (sx < -24 || sx > w + 24 || sy < -24 || sy > h + 24) continue;
        const pts = switchStatePoints(
          this.mapData.switch_leg_vectors?.[item.f.code],
          st === -1 ? 2 : st
        );
        ctx.strokeStyle = swColors[st] || '#808080';
        ctx.lineWidth = Math.max(0.9, SWITCH_INDICATOR_WIDTH * swScale);
        ctx.beginPath();
        ctx.moveTo(sx + pts[0][0] * swScale, sy + pts[0][1] * swScale);
        for (let i = 1; i < pts.length; i++) {
          ctx.lineTo(sx + pts[i][0] * swScale, sy + pts[i][1] * swScale);
        }
        ctx.stroke();
      }
    }

    // 2d. Signal Masts & Lamp Heads (culled)
    const sigStateMap = this.stationMode
      ? this.currentStationFrame?.signals || {}
      : this.currentRouteFrame?.active_signals || null;
    const usesRaw = this.stationMode
      ? !!this.currentStationFrame?.raw_signal_values
      : !!this.currentRouteFrame?.raw_signal_values;
    const shuntingSet = new Set(this.currentRouteFrame?.shunting_signal_codes || []);

    let anyFlashing = false;
    ctx.lineCap = 'round';
    for (const item of this.overlayItems.signals) {
      const sx = toX(item.rx);
      const sy = toY(item.ry);
      if (sx < -40 || sx > w + 40 || sy < -40 || sy > h + 40) continue;

      const f = item.f;
      const sc = sigScale;

      // Mast
      ctx.strokeStyle = MAP_BASE_COLOR;
      ctx.lineWidth = Math.max(1.0, 4.0 * sc);
      ctx.beginPath();
      ctx.moveTo(sx + item.p0[0] * sc, sy + item.p0[1] * sc);
      ctx.lineTo(sx + item.p1[0] * sc, sy + item.p1[1] * sc);
      if (f.install_type === 1) {
        ctx.moveTo(sx + item.p2[0] * sc, sy + item.p2[1] * sc);
        ctx.lineTo(sx + item.p3[0] * sc, sy + item.p3[1] * sc);
      }
      ctx.stroke();

      // Base
      ctx.lineWidth = Math.max(1.5, 8.0 * sc);
      ctx.beginPath();
      ctx.moveTo(sx + item.b0[0] * sc, sy + item.b0[1] * sc);
      ctx.lineTo(sx + item.b1[0] * sc, sy + item.b1[1] * sc);
      ctx.stroke();

      // Lamp Head
      const hx = sx + item.head[0] * sc;
      const hy = sy + item.head[1] * sc;
      const hr = 18.0 * sc;
      let fill = 'transparent';
      let border = MAP_BASE_COLOR;
      const state = sigStateMap?.[f.code];
      const flashing = !!flash && usesRaw && FLASHING_ASPECTS.has(state);

      if (state !== undefined) {
        if (usesRaw) {
          if (state === -1) {
            fill = 'transparent';
            border = '#808080';
          } else {
            let color = SIGNAL_ASPECT_COLORS[state] || 'transparent';
            if (color === '#0000ff' && (f.attach === 1 || f.function_type !== 5)) {
              color = '#ff0000';
            }
            if (state === 8 && f.function_type === 5) color = '#0000ff';
            fill = color;
            border = color === 'transparent' ? MAP_BASE_COLOR : color;
          }
        } else {
          // Non-raw route mode: 3=open, 4=closed
          if (state === 3) {
            const isShunt = f.function_type === 5 || shuntingSet.has(f.code);
            fill = border = isShunt ? '#ffffff' : '#99ff33';
          } else if (state === 4) {
            const isShunt = f.function_type === 5 && f.attach !== 1;
            fill = border = isShunt ? '#0000ff' : '#ff0000';
          }
        }
      }

      ctx.beginPath();
      ctx.arc(hx, hy, hr, 0, Math.PI * 2);

      if (usesRaw && (state === 6 || state === 7 || state === 12 || state === 13)) {
        const grad = ctx.createLinearGradient(hx - hr, hy - hr, hx + hr, hy + hr);
        const pair = state === 12 ? ['#99ff33', '#ffff00']
          : state === 13 ? ['#ff0000', '#ffffff'] : ['#ffff00', '#ffff00'];
        if (state === 7 && flashing) {
          grad.addColorStop(0, 'transparent');
          grad.addColorStop(0.5, 'transparent');
          grad.addColorStop(0.55, '#ffff00');
          grad.addColorStop(1, '#ffff00');
        } else {
          grad.addColorStop(0, pair[0]);
          grad.addColorStop(0.45, pair[0]);
          grad.addColorStop(0.5, '#202020');
          grad.addColorStop(0.55, pair[1]);
          grad.addColorStop(1, pair[1]);
        }
        ctx.fillStyle = grad;
        ctx.fill();
      } else if (fill !== 'transparent' && !flashing) {
        ctx.fillStyle = fill;
        ctx.fill();
      }

      if (flashing && fill !== 'transparent') {
        anyFlashing = true;
        flash.beginPath();
        flash.arc(hx, hy, hr, 0, Math.PI * 2);
        if (state === 7) {
          const grad = flash.createLinearGradient(hx - hr, hy - hr, hx + hr, hy + hr);
          grad.addColorStop(0, '#ffff00');
          grad.addColorStop(0.45, '#ffff00');
          grad.addColorStop(0.5, '#202020');
          grad.addColorStop(0.55, '#ffff00');
          grad.addColorStop(1, '#ffff00');
          flash.fillStyle = grad;
        } else {
          flash.fillStyle = fill;
        }
        flash.fill();
      }
      ctx.strokeStyle = border;
      ctx.lineWidth = Math.max(1.0, 4.0 * sc);
      ctx.stroke();
    }
    this.updateFlashing(anyFlashing);

    // 2e. Route Point Highlights (start/via/end signals & required switches)
    if (this.currentRouteFrame?.point_overlays?.length) {
      for (const pt of this.currentRouteFrame.point_overlays) {
        const feat = this.featureByCode.get(pt.code);
        if (!feat || !feat.parts[0]?.[0]) continue;
        let sx = toX(feat.parts[0][0][0] - this.originX);
        let sy = toY(feat.parts[0][0][1] - this.originY);
        if (pt.feature_type === '道岔' && [2, 3, 4].includes(pt.switch_state)) {
          continue; // Rendered via native legs
        }
        let r = 2.5 * pt.radius_factor;
        if (pt.feature_type === '信号机') {
          const [ox, oy] = signalHeadOffset(feat);
          sx += ox * sigScale;
          sy += oy * sigScale;
          r *= 2.0 * sigScale;
        }
        ctx.beginPath();
        ctx.arc(sx, sy, Math.max(6, r), 0, Math.PI * 2);
        ctx.fillStyle = 'rgba(255,255,255,0.14)';
        ctx.fill();
        ctx.strokeStyle = pt.color;
        ctx.lineWidth = 2.8;
        ctx.stroke();
      }
    }

    // 2f. Graph Labels (culled + zoom threshold)
    ctx.textBaseline = 'top';
    for (const lbl of this.overlayItems.labels) {
      const alwaysShow = lbl.category === 50 || lbl.category === 96;
      if (!alwaysShow && !showDetailLabels) continue;
      const sx = toX(lbl.rx);
      const sy = toY(lbl.ry);
      if (sx < -120 || sx > w + 120 || sy < -40 || sy > h + 40) continue;

      const ptSize = graphLabelPointSize(this.mapTextSize, lbl.category);
      const pxSize = Math.round(ptSize * 1.333);
      const weight =
        lbl.category === 2 || lbl.category === 50
          ? '700'
          : lbl.category === 3 || lbl.category === 96
            ? '600'
            : '400';
      ctx.font = `${weight} ${pxSize}px "Microsoft YaHei UI", "Noto Sans CJK SC", sans-serif`;

      let color = lbl.category === 2 ? '#ffffff' : '#ffff00';
      if (lbl.isSwitch && activeSwitches && activeSwitches[lbl.code] !== undefined) {
        color = swColors[activeSwitches[lbl.code]] || '#ffffff';
      }
      ctx.fillStyle = color;

      const offsetY = ptSize * 0.5;
      if (lbl.category === 3) {
        ctx.textAlign = 'left';
        ctx.fillText(lbl.name, sx, sy + offsetY);
      } else if (lbl.category === 2) {
        ctx.textAlign = 'center';
        ctx.fillText(lbl.name, sx, sy + offsetY);
      } else {
        ctx.textAlign = 'center';
        ctx.fillText(lbl.name, sx, sy - pxSize + offsetY);
      }
    }

    // 2g. Feature Locator Crosshair (orange #ff922b, always crisp screen size)
    if (this.locatedFeature) {
      const pts = this.locatedFeature.parts.flat();
      if (pts.length) {
        const anchor = pts[Math.floor(pts.length / 2)];
        const sx = toX(anchor[0] - this.originX);
        const sy = toY(anchor[1] - this.originY);
        ctx.strokeStyle = '#ff922b';
        ctx.lineWidth = 2.6;
        ctx.beginPath();
        ctx.arc(sx, sy, 17, 0, Math.PI * 2);
        ctx.moveTo(sx - 24, sy);
        ctx.lineTo(sx + 24, sy);
        ctx.moveTo(sx, sy - 24);
        ctx.lineTo(sx, sy + 24);
        ctx.stroke();

        ctx.fillStyle = '#ff922b';
        ctx.font = '700 14px "Microsoft YaHei UI", "Noto Sans CJK SC", sans-serif';
        ctx.textAlign = 'left';
        ctx.textBaseline = 'top';
        ctx.fillText(
          `异常要素：${this.locatedFeature.name || this.locatedFeature.code}`,
          sx + 20,
          sy - 34
        );
      }
    }
  }

  drawFallbackLines2D(ctx, w, h, showCfg) {
    const drawBatch = (segs) => {
      let style = null;
      let width = 0;
      for (const s of segs) {
        const x0 = s.x0 * this.scale + this.panX;
        const y0 = s.y0 * this.scale + this.panY;
        const x1 = s.x1 * this.scale + this.panX;
        const y1 = s.y1 * this.scale + this.panY;
        if (
          Math.max(x0, x1) < -10 ||
          Math.min(x0, x1) > w + 10 ||
          Math.max(y0, y1) < -10 ||
          Math.min(y0, y1) > h + 10
        ) continue;
        if (s.hex !== style || s.w !== width) {
          if (style !== null) ctx.stroke();
          style = s.hex;
          width = s.w;
          ctx.strokeStyle = style;
          ctx.lineWidth = width;
          ctx.beginPath();
        }
        ctx.moveTo(x0, y0);
        ctx.lineTo(x1, y1);
      }
      if (style !== null) ctx.stroke();
    };
    ctx.lineCap = 'round';
    drawBatch(this.staticSegments);
    if (showCfg) drawBatch(this.configuredSegments);
    drawBatch(this.cutoutSegments);
    drawBatch(this.dynamicSegments);
  }

  updateHoverTooltip(mx, my) {
    if (!this.mapData) return;
    let bestDist = 14;
    let tip = '';
    const sc = signalIconScale(this.zoomPercent());

    // Check signals first
    for (const item of this.overlayItems.signals) {
      const sx = item.rx * this.scale + this.panX + item.head[0] * sc;
      const sy = item.ry * this.scale + this.panY + item.head[1] * sc;
      const d = Math.hypot(mx - sx, my - sy);
      if (d < bestDist) {
        bestDist = d;
        const f = item.f;
        const st = this.stationMode
          ? this.currentStationFrame?.signals?.[f.code]
          : this.currentRouteFrame?.active_signals?.[f.code];
        const stLabel = st !== undefined ? SIGNAL_ASPECT_LABELS[st] || String(st) : '无信号';
        const kind = f.function_type === 5 ? '调车信号' : '列车信号';
        tip = `信号机  ${f.name}\n${f.code}\n类型：${kind}\n状态：${stLabel}`;
      }
    }

    // Check switches
    for (const item of this.overlayItems.switches) {
      const sx = item.rx * this.scale + this.panX;
      const sy = item.ry * this.scale + this.panY;
      const d = Math.hypot(mx - sx, my - sy);
      if (d < bestDist) {
        bestDist = d;
        const f = item.f;
        const st = this.stationMode ? this.currentStationFrame?.switches?.[f.code] : undefined;
        const stLabel =
          st === 2 ? '定位' : st === 3 ? '反位' : st === 4 ? '转换中/四开' : st === -1 ? '未知' : '—';
        tip = `道岔  ${f.name}\n${f.code}\n状态：${stLabel}`;
      }
    }

    // Check route track overlays
    if (!tip && this.currentRouteFrame?.track_overlays?.length) {
      for (const ov of this.currentRouteFrame.track_overlays) {
        const feat = this.featureByCode.get(ov.code);
        if (!feat) continue;
        for (const part of feat.parts) {
          for (let i = 0; i + 1 < part.length; i++) {
            const x0 = (part[i][0] - this.originX) * this.scale + this.panX;
            const y0 = (part[i][1] - this.originY) * this.scale + this.panY;
            const x1 = (part[i + 1][0] - this.originX) * this.scale + this.panX;
            const y1 = (part[i + 1][1] - this.originY) * this.scale + this.panY;
            const d = pointSegDist(mx, my, x0, y0, x1, y1);
            if (d < 8) {
              tip = ov.tooltip;
              break;
            }
          }
          if (tip) break;
        }
        if (tip) break;
      }
    }

    if (tip) {
      this.tooltipEl.textContent = tip;
      this.tooltipEl.style.left = `${Math.min(mx + 14, this.viewportEl.clientWidth - 280)}px`;
      this.tooltipEl.style.top = `${Math.min(my + 14, this.viewportEl.clientHeight - 110)}px`;
      this.tooltipEl.classList.remove('hidden');
    } else {
      this.tooltipEl.classList.add('hidden');
    }
  }
}

function pointSegDist(px, py, x0, y0, x1, y1) {
  const dx = x1 - x0;
  const dy = y1 - y0;
  const l2 = dx * dx + dy * dy;
  if (l2 < 1e-6) return Math.hypot(px - x0, py - y0);
  const t = Math.max(0, Math.min(1, ((px - x0) * dx + (py - y0) * dy) / l2));
  return Math.hypot(px - (x0 + t * dx), py - (y0 + t * dy));
}
