import { expect, it } from 'vitest';
import {
  computeRasterBandScanDurationSec,
  DEFAULT_RUIDA_MOTION_CALIBRATION,
  extractActiveRowWidthsMmFromMask,
  learnEmpiricalDurationRatio,
  resetMotionEmpiricalMultiplier,
} from '../workbench/motionTiming';
import {
  adjustTimerEstimatedSec,
  armJobTimerWatch,
  computeLiveProductionPace,
  computeLiveTimerSnapshot,
  createInitialJobTimerState,
  finishJobTimerExecution,
  pauseJobTimerExecution,
  resumeJobTimerExecution,
  startJobTimerExecution,
  syncArmedTimerEstimate,
  toggleManualZeroAlert,
} from '../workbench/jobTimerAlert';

const scan = { minX: 0, maxX: 100, minY: 0, maxY: 10, speedMmPerSec: 600, lineIntervalMm: .1, bidirectional: true, passes: 1 };
it('conserva las filas blancas en la máscara pero no las cuenta como barridos de grabado', () => {
  const widths = extractActiveRowWidthsMmFromMask({ cols: 100, rows: 100,
    rowRuns: Array.from({ length: 100 }, (_, i) => i >= 40 && i < 50 ? [[0, 1]] : []) }, 100);
  expect(widths).toHaveLength(100);
  expect(widths[0]).toBe(0);
  const sparse = computeRasterBandScanDurationSec({ ...scan, activeRowWidthsMm: widths });
  const full = computeRasterBandScanDurationSec(scan);
  expect(sparse.scanLinesCount).toBe(10);
  expect(sparse.totalScanDistanceMm).toBe(1000);
  expect(sparse.durationSec).toBeLessThan(full.durationSec / 4);
  expect(computeRasterBandScanDurationSec({ ...scan, passes: 2, activeRowWidthsMm: widths }).durationSec).toBeCloseTo(sparse.durationSec * 2);
});
it('una imagen blanca no agrega tiempo ni distancia de grabado', () => {
  expect(computeRasterBandScanDurationSec({ ...scan, activeRowWidthsMm: Array(100).fill(0) })).toEqual({ durationSec: 0, totalScanDistanceMm: 0, scanLinesCount: 0 });
});
it('la hora estimada no salta en cada tick y las pausas no suman al tiempo trabajado', () => {
  const state = startJobTimerExecution(createInitialJobTimerState(), { source: 'manual', estimatedTotalSec: 10 }, 1000);
  expect(computeLiveTimerSnapshot(state, 1250).estimatedFinishAtMs).toBe(11000);
  expect(computeLiveTimerSnapshot(state, 1750).estimatedFinishAtMs).toBe(11000);
  const paused = pauseJobTimerExecution(state, 4000);
  const resumed = resumeJobTimerExecution(paused, 9000);
  expect(computeLiveTimerSnapshot(resumed, 10000).elapsedSec).toBe(4);
  expect(computeLiveTimerSnapshot(resumed, 10000).estimatedFinishAtMs).toBe(16000);
  expect(computeLiveTimerSnapshot(resumed, 18000).overtimeSec).toBe(2);
  expect(state.autoAlertOnManualZero).toBe(false);
});
it('una parada detectada no confirma fin ni agrega el tiempo de confirmación al cronómetro', () => {
  const armed = armJobTimerWatch(createInitialJobTimerState(), { jobName: 'TEST', totalPieces: 40, estimatedTotalSec: 120 }, 0);
  const running = startJobTimerExecution(armed, { source: 'hardware' }, 1000);
  expect(running.startedFromArmed).toBe(true);
  const stopped = finishJobTimerExecution(running, 121000, false);
  expect(stopped.completionConfirmed).toBe(false);
  const confirmed = finishJobTimerExecution(stopped, 150000, true);
  expect(confirmed.completionConfirmed).toBe(true);
  expect(computeLiveTimerSnapshot(confirmed, 150000).elapsedSec).toBe(120);
});

it('sincroniza estimado armado, ajusta +/-1 min, calcula ritmo y resetea multiplicador empírico', () => {
  const armed = armJobTimerWatch(createInitialJobTimerState(), { jobName: 'ECO_01', totalPieces: 100, estimatedTotalSec: 300 }, 0);
  const synced = syncArmedTimerEstimate(armed, { totalPieces: 120, estimatedTotalSec: 360 });
  expect(synced.totalPieces).toBe(120);
  expect(synced.estimatedTotalSec).toBe(360);

  const adjusted = adjustTimerEstimatedSec(adjustTimerEstimatedSec(synced, -60), -500);
  expect(adjusted.estimatedTotalSec).toBe(10);

  const toggled = toggleManualZeroAlert(adjusted);
  expect(toggled.autoAlertOnManualZero).toBe(true);

  const pace = computeLiveProductionPace({
    elapsedSec: 60,
    progressPercent: 25,
    totalPieces: 120,
    estimatedTotalSec: 360,
  });
  expect(pace).toEqual({ secPerPiece: 2, piecesPerMin: 30, fromLiveElapsed: true });

  const learned = learnEmpiricalDurationRatio(DEFAULT_RUIDA_MOTION_CALIBRATION, 110, 100, 5000);
  expect(learned.empiricalTimeMultiplier).toBeGreaterThan(1);
  const reset = resetMotionEmpiricalMultiplier(learned, 6000);
  expect(reset.empiricalTimeMultiplier).toBe(1);
});
