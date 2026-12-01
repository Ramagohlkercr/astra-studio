import { Millimeters } from '../types';
import { roundMm } from '../geometry/geometryEngine';

export type RotaryAccessoryType = 'roller' | 'chuck';
export type RotaryDirection = 'normal' | 'inverted';

/**
 * Tres estados de calibración física:
 * - 'uncalibrated': No calibrado. Los pasos son meramente ilustrativos.
 * - 'calculated_pending': Corrección calculada matemáticamente, pendiente de probar en la máquina.
 * - 'verified_physical': Prueba física ejecutada y confirmada explícitamente por el operador.
 */
export type CalibrationStatus = 'uncalibrated' | 'calculated_pending' | 'verified_physical';

export type RotaryCalibrationMethod = 'angular_360' | 'linear_caliper';
export type LinearMeasurementMode = 'surface_arc' | 'caliper_chord';

export interface CalibrationEvidence {
  method: RotaryCalibrationMethod;
  expectedValue: number;
  measuredValue: number;
  effectiveRealArcMm?: number;
  linearMode?: LinearMeasurementMode;
  operatorNotes?: string;
  verifiedAtIso: string;
}

export interface RotaryAccessoryProfile {
  id: string;
  name: string;
  type: RotaryAccessoryType;
  /** Diámetro del rodillo motriz (mm). Obligatorio para rodillos; no aplica para mandril */
  rollerDiameterMm?: Millimeters;
  /**
   * Pasos por vuelta del motor/driver (steps per rotation).
   * ATENCIÓN: Si calibrationStatus !== 'verified_physical', este valor es sólo orientativo.
   */
  stepsPerRotation: number;
  /** Sentido de giro configurado (orientación de montaje en la ficha técnica) */
  rotationDirection: RotaryDirection;

  /** Estado estricto de calibración */
  calibrationStatus: CalibrationStatus;

  /** Valor de pasos propuesto pendiente de verificación física */
  proposedStepsPerRotation?: number;

  /** Evidencia explícita registrada por el operador al verificar en máquina */
  verificationEvidence?: CalibrationEvidence;

  /** Valor anterior de pasos por vuelta antes de la última modificación (permite deshacer) */
  previousStepsPerRotation?: number;

  /** Factor multiplicador directo en eje Y calculado por Astra Studio para compilar .RD sin LightBurn */
  calibrationScaleY?: number;
  /** IP de la controladora Ruida donde se calibró/conectó por última vez */
  linkedControllerIp?: string;
  /** Si debe auto-aplicar la calibración guardada apenas conecta la máquina */
  autoCalibrateOnConnect?: boolean;

  /** Retrocompatibilidad con esquemas anteriores */
  isCalibrated?: boolean;
  calibratedAtIso?: string;
  calibrationMethod?: RotaryCalibrationMethod;

  /** Perfil integrado de taller o creado por el operador */
  isBuiltIn?: boolean;
  notes?: string;
}

export const STORAGE_KEY_ROTARY_PROFILES = 'ASTRA_ROTARY_ACCESSORY_PROFILES';
export const STORAGE_KEY_CALIBRATION_LOG = 'ASTRA_ROTARY_CALIBRATION_LOG';

export const DEFAULT_ROTARY_ACCESSORY_PROFILES: RotaryAccessoryProfile[] = [
  {
    id: 'vank-sanou-chuck',
    name: 'Mandril Sanou 3 Mordazas (Vank 9060 / Eje Y)',
    type: 'chuck',
    stepsPerRotation: 3200,
    rotationDirection: 'normal',
    calibrationStatus: 'uncalibrated',
    isCalibrated: false,
    isBuiltIn: true,
    notes: 'Mandril Sanou conectado al eje Y de la Vank 9060 (Ruida RDC8445S). Los 3200 pasos son ilustrativos; requiere calibración física real con giro 360° o patrón métrico.',
  },
  {
    id: 'vank-roller-standard',
    name: 'Rotativo de Rodillos Vank 9060',
    type: 'roller',
    rollerDiameterMm: 50.0,
    stepsPerRotation: 3200,
    rotationDirection: 'normal',
    calibrationStatus: 'uncalibrated',
    isCalibrated: false,
    isBuiltIn: true,
    notes: 'Accesorio de rodillos dobles. Los 3200 pasos y el diámetro de 50 mm son ilustrativos; deben medirse y calibrarse en el banco de trabajo.',
  },
  {
    id: 'vank-chuck-standard',
    name: 'Mandril 3 Mordazas (Chuck Estándar)',
    type: 'chuck',
    stepsPerRotation: 3200,
    rotationDirection: 'normal',
    calibrationStatus: 'uncalibrated',
    isCalibrated: false,
    isBuiltIn: true,
    notes: 'Plato autocentrante estándar para copas, mates y formas cónicas. Pasos ilustrativos no verificados.',
  },
];

interface MinimalStorage {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem(key: string): void;
}

function getStorage(): MinimalStorage | undefined {
  return (globalThis as { localStorage?: MinimalStorage }).localStorage;
}

export function loadRotaryAccessoryProfiles(): RotaryAccessoryProfile[] {
  const storage = getStorage();
  if (!storage) {
    return structuredClone(DEFAULT_ROTARY_ACCESSORY_PROFILES);
  }
  try {
    const raw = storage.getItem(STORAGE_KEY_ROTARY_PROFILES);
    if (!raw) return structuredClone(DEFAULT_ROTARY_ACCESSORY_PROFILES);
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed) || parsed.length === 0) {
      return structuredClone(DEFAULT_ROTARY_ACCESSORY_PROFILES);
    }
    const sanitized = parsed.map(sanitizeAccessoryProfile).filter((p): p is RotaryAccessoryProfile => p !== null);
    if (sanitized.length === 0) return structuredClone(DEFAULT_ROTARY_ACCESSORY_PROFILES);

    // Asegurar que perfiles clave de fábrica estén presentes
    for (const def of DEFAULT_ROTARY_ACCESSORY_PROFILES) {
      if (!sanitized.some((p) => p.id === def.id)) {
        sanitized.push(structuredClone(def));
      }
    }
    return sanitized;
  } catch {
    return structuredClone(DEFAULT_ROTARY_ACCESSORY_PROFILES);
  }
}

export function saveRotaryAccessoryProfiles(profiles: RotaryAccessoryProfile[]): { success: boolean; error?: string } {
  const storage = getStorage();
  if (!storage) return { success: false, error: 'Almacenamiento no disponible en este entorno.' };
  try {
    storage.setItem(STORAGE_KEY_ROTARY_PROFILES, JSON.stringify(profiles));
    return { success: true };
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    console.error('Error al guardar perfiles de accesorios rotativos:', message);
    return { success: false, error: message };
  }
}

export function saveRotaryAccessoryProfile(profile: RotaryAccessoryProfile): RotaryAccessoryProfile[] {
  const current = loadRotaryAccessoryProfiles();
  const existingIdx = current.findIndex((p) => p.id === profile.id);
  let updated: RotaryAccessoryProfile[];
  if (existingIdx >= 0) {
    updated = [...current];
    updated[existingIdx] = { ...profile, isBuiltIn: current[existingIdx].isBuiltIn && profile.isBuiltIn };
  } else {
    updated = [...current, profile];
  }
  saveRotaryAccessoryProfiles(updated);
  return updated;
}

export function deleteRotaryAccessoryProfile(id: string): RotaryAccessoryProfile[] {
  const current = loadRotaryAccessoryProfiles();
  const updated = current.filter((p) => p.id !== id || p.isBuiltIn);
  saveRotaryAccessoryProfiles(updated);
  return updated;
}

/**
 * Registra una propuesta de calibración calculada, dejándola en estado 'calculated_pending'.
 * NO la marca como verificada físicamente hasta que el operador confirme la prueba en máquina.
 */
export function recordProposedCalibration(
  profileId: string,
  computedSteps: number,
  method: RotaryCalibrationMethod,
  evidenceParams?: {
    expectedValue: number;
    measuredValue: number;
    effectiveRealArcMm?: number;
    linearMode?: LinearMeasurementMode;
    operatorNotes?: string;
  }
): { success: boolean; updatedProfiles: RotaryAccessoryProfile[]; updatedProfile: RotaryAccessoryProfile | null; error?: string } {
  const current = loadRotaryAccessoryProfiles();
  const idx = current.findIndex((p) => p.id === profileId);
  if (idx < 0) {
    return { success: false, updatedProfiles: current, updatedProfile: null, error: 'Perfil no encontrado.' };
  }

  const existing = current[idx];
  const roundedSteps = roundMm(computedSteps, 3);
  const updatedProfile: RotaryAccessoryProfile = {
    ...existing,
    calibrationStatus: 'calculated_pending',
    proposedStepsPerRotation: roundedSteps,
    previousStepsPerRotation: existing.previousStepsPerRotation ?? existing.stepsPerRotation,
    isCalibrated: false, // Sólo se vuelve true al verificar físicamente
    calibrationMethod: method,
    notes: existing.notes,
  };

  const updatedProfiles = [...current];
  updatedProfiles[idx] = updatedProfile;
  const saveResult = saveRotaryAccessoryProfiles(updatedProfiles);
  return {
    success: saveResult.success,
    updatedProfiles,
    updatedProfile,
    error: saveResult.error,
  };
}

/**
 * Confirma explícitamente la verificación física de la calibración en máquina real por el operador.
 * Requiere registrar evidencia y fecha, estableciendo el estado 'verified_physical'.
 */
export function confirmPhysicalVerification(
  profileId: string,
  evidence: Omit<CalibrationEvidence, 'verifiedAtIso'>
): { success: boolean; updatedProfiles: RotaryAccessoryProfile[]; updatedProfile: RotaryAccessoryProfile | null; error?: string } {
  const current = loadRotaryAccessoryProfiles();
  const idx = current.findIndex((p) => p.id === profileId);
  if (idx < 0) {
    return { success: false, updatedProfiles: current, updatedProfile: null, error: 'Perfil no encontrado.' };
  }

  const existing = current[idx];
  const newSteps = existing.proposedStepsPerRotation || existing.stepsPerRotation;
  const nowIso = new Date().toISOString();

  const fullEvidence: CalibrationEvidence = {
    ...evidence,
    verifiedAtIso: nowIso,
  };

  const updatedProfile: RotaryAccessoryProfile = {
    ...existing,
    stepsPerRotation: newSteps,
    proposedStepsPerRotation: undefined,
    previousStepsPerRotation: existing.previousStepsPerRotation ?? existing.stepsPerRotation,
    calibrationStatus: 'verified_physical',
    isCalibrated: true,
    calibratedAtIso: nowIso,
    calibrationMethod: evidence.method,
    verificationEvidence: fullEvidence,
  };

  const updatedProfiles = [...current];
  updatedProfiles[idx] = updatedProfile;
  const saveResult = saveRotaryAccessoryProfiles(updatedProfiles);
  return {
    success: saveResult.success,
    updatedProfiles,
    updatedProfile,
    error: saveResult.error,
  };
}

/**
 * Reversión directa / Deshacer al valor anterior de pasos.
 */
export function revertCalibrationOnProfile(
  profileId: string
): { success: boolean; updatedProfiles: RotaryAccessoryProfile[]; revertedProfile: RotaryAccessoryProfile | null; error?: string } {
  const current = loadRotaryAccessoryProfiles();
  const idx = current.findIndex((p) => p.id === profileId);
  if (idx < 0) {
    return { success: false, updatedProfiles: current, revertedProfile: null, error: 'Perfil no encontrado.' };
  }

  const existing = current[idx];
  if (existing.previousStepsPerRotation === undefined) {
    return { success: true, updatedProfiles: current, revertedProfile: existing };
  }

  const revertedProfile: RotaryAccessoryProfile = {
    ...existing,
    stepsPerRotation: existing.previousStepsPerRotation,
    proposedStepsPerRotation: undefined,
    previousStepsPerRotation: undefined,
    calibrationScaleY: 1,
    calibrationStatus: 'uncalibrated',
    isCalibrated: false,
    calibratedAtIso: undefined,
    calibrationMethod: undefined,
    verificationEvidence: undefined,
  };

  const updatedProfiles = [...current];
  updatedProfiles[idx] = revertedProfile;
  const saveResult = saveRotaryAccessoryProfiles(updatedProfiles);
  return {
    success: saveResult.success,
    updatedProfiles,
    revertedProfile,
    error: saveResult.error,
  };
}

/**
 * Sanitiza un perfil asegurando que no se declare como 'verified_physical' sin evidencia registrada.
 */
export function sanitizeAccessoryProfile(raw: unknown): RotaryAccessoryProfile | null {
  if (!raw || typeof raw !== 'object') return null;
  const p = raw as Partial<RotaryAccessoryProfile>;
  if (!p.id || typeof p.id !== 'string') return null;
  if (!p.name || typeof p.name !== 'string') return null;
  const type: RotaryAccessoryType = p.type === 'chuck' ? 'chuck' : 'roller';
  const steps = Number(p.stepsPerRotation);
  if (!Number.isFinite(steps) || steps <= 0) return null;
  const rollerD = p.rollerDiameterMm !== undefined ? Number(p.rollerDiameterMm) : undefined;
  const prevSteps = p.previousStepsPerRotation !== undefined && Number.isFinite(Number(p.previousStepsPerRotation))
    ? roundMm(Number(p.previousStepsPerRotation), 3)
    : undefined;
  const propSteps = p.proposedStepsPerRotation !== undefined && Number.isFinite(Number(p.proposedStepsPerRotation))
    ? roundMm(Number(p.proposedStepsPerRotation), 3)
    : undefined;

  // Validación estricta del estado de calibración
  let calibrationStatus: CalibrationStatus = 'uncalibrated';
  const hasEvidence = p.verificationEvidence && typeof p.verificationEvidence.verifiedAtIso === 'string';
  const hasLegacyCalibration = p.isCalibrated === true && typeof p.calibratedAtIso === 'string';

  if (p.calibrationStatus === 'verified_physical' && (hasEvidence || hasLegacyCalibration)) {
    calibrationStatus = 'verified_physical';
  } else if (p.calibrationStatus === 'calculated_pending' || propSteps !== undefined) {
    calibrationStatus = 'calculated_pending';
  } else if (hasEvidence || hasLegacyCalibration) {
    calibrationStatus = 'verified_physical';
  }

  const isCalibrated = calibrationStatus === 'verified_physical';

  const rawScaleY =
    p.calibrationScaleY !== undefined ? Number(p.calibrationScaleY) : undefined;
  const calibrationScaleY =
    rawScaleY !== undefined && Number.isFinite(rawScaleY) && rawScaleY >= 0.1 && rawScaleY <= 10
      ? roundMm(rawScaleY, 5)
      : undefined;

  return {
    id: p.id,
    name: p.name,
    type,
    rollerDiameterMm: type === 'roller' ? roundMm(rollerD ?? 50.0, 2) : undefined,
    stepsPerRotation: roundMm(steps, 3),
    rotationDirection: p.rotationDirection === 'inverted' ? 'inverted' : 'normal',
    calibrationStatus,
    proposedStepsPerRotation: propSteps,
    previousStepsPerRotation: prevSteps,
    calibrationScaleY,
    linkedControllerIp: typeof p.linkedControllerIp === 'string' ? p.linkedControllerIp : undefined,
    autoCalibrateOnConnect:
      p.autoCalibrateOnConnect === undefined ? true : Boolean(p.autoCalibrateOnConnect),
    verificationEvidence: p.verificationEvidence,
    isCalibrated,
    calibratedAtIso: typeof p.calibratedAtIso === 'string' ? p.calibratedAtIso : undefined,
    calibrationMethod: p.calibrationMethod === 'linear_caliper' || p.calibrationMethod === 'angular_360'
      ? p.calibrationMethod
      : undefined,
    isBuiltIn: Boolean(p.isBuiltIn),
    notes: typeof p.notes === 'string' ? p.notes : '',
  };
}

// ============================================================================
// ASISTENTE DE CALIBRACIÓN: CÁLCULO RIGUROSO DE CUERDA VS. ARCO
// ============================================================================

export interface RotaryCalibrationRecord {
  id: string;
  timestampIso: string;
  accessoryId?: string;
  accessoryName?: string;
  method: RotaryCalibrationMethod;
  initialSteps: number;
  expectedValue: number;
  measuredValue: number;
  computedSteps: number;
  linearMode?: LinearMeasurementMode;
  effectiveRealArcMm?: number;
  operatorNotes?: string;
}

export interface LinearCalibrationParams {
  currentSteps: number;
  expectedArcMm: number;
  measuredValueMm: number;
  mode: LinearMeasurementMode;
  /** Diámetro del objeto (mm). Requerido para mode === 'caliper_chord' */
  objectDiameterMm?: number;
  /** Si el objeto es cónico (diámetro variable) */
  isTapered?: boolean;
}

export interface LinearCalibrationResult {
  valid: boolean;
  error?: string;
  warning?: string;
  expectedArcMm: number;
  measuredValueMm: number;
  mode: LinearMeasurementMode;
  effectiveRealArcMm: number;
  ratio: number;
  computedSteps: number;
}

/**
 * Calcula con rigor geométrico la calibración lineal.
 *
 * Restricciones geométricas fundamentales:
 * 1. Restringido a cilindros de diámetro constante: Si el objeto es cónico (isTapered),
 *    la medición con calibre rígido (cuerda) no es matemáticamente unívoca porque el diámetro
 *    varía a lo largo de X y el calibre no asienta en un corte ortogonal al eje. En conos
 *    se debe usar cinta métrica flexible sobre la superficie o calibrar en un cilindro recto.
 * 2. Cuerda menor al diámetro (c < D): Una cuerda recta no puede ser mayor o igual al diámetro.
 * 3. Alerta de ángulo crítico: Si c > 0.85 * D (ángulo mayor a 115°), las puntas del calibre
 *    pierden precisión por el ángulo de deslizamiento tangencial; se advierte al operador.
 */
export function computeDetailedLinearCalibration(params: LinearCalibrationParams): LinearCalibrationResult {
  const { currentSteps, expectedArcMm, measuredValueMm, mode, objectDiameterMm, isTapered } = params;

  if (
    !Number.isFinite(currentSteps) ||
    !Number.isFinite(expectedArcMm) ||
    !Number.isFinite(measuredValueMm) ||
    currentSteps <= 0 ||
    expectedArcMm <= 0 ||
    measuredValueMm <= 0
  ) {
    return {
      valid: false,
      error: 'Valores numéricos inválidos o menores o iguales a cero.',
      expectedArcMm: expectedArcMm || 0,
      measuredValueMm: measuredValueMm || 0,
      mode,
      effectiveRealArcMm: 0,
      ratio: 1,
      computedSteps: currentSteps || 0,
    };
  }

  // Restricción: No admitir medición con calibre rígido sobre conos
  if (isTapered && mode === 'caliper_chord') {
    return {
      valid: false,
      error: 'La medición con calibre rígido (cuerda recta) no es unívoca en conos porque el diámetro varía a lo largo del eje. Para calibrar sobre un objeto cónico utilice cinta flexible (arco superficial) o monte una probeta cilíndrica recta.',
      expectedArcMm,
      measuredValueMm,
      mode,
      effectiveRealArcMm: 0,
      ratio: 1,
      computedSteps: currentSteps,
    };
  }

  let effectiveRealArcMm: number;
  let warning: string | undefined;

  if (mode === 'surface_arc') {
    effectiveRealArcMm = measuredValueMm;
  } else {
    // Modo calibre rígido (cuerda)
    if (!objectDiameterMm || !Number.isFinite(objectDiameterMm) || objectDiameterMm <= 0) {
      return {
        valid: false,
        error: 'Para medir con calibre rígido se requiere especificar un diámetro de objeto válido mayor a cero.',
        expectedArcMm,
        measuredValueMm,
        mode,
        effectiveRealArcMm: 0,
        ratio: 1,
        computedSteps: currentSteps,
      };
    }

    if (measuredValueMm >= objectDiameterMm) {
      return {
        valid: false,
        error: `La distancia recta medida con calibre (${measuredValueMm} mm) no puede ser igual o mayor al diámetro del objeto (${objectDiameterMm} mm).`,
        expectedArcMm,
        measuredValueMm,
        mode,
        effectiveRealArcMm: 0,
        ratio: 1,
        computedSteps: currentSteps,
      };
    }

    // Advertencia de ángulo obtuso (c > 0.85 * D)
    if (measuredValueMm > 0.85 * objectDiameterMm) {
      warning = `La cuerda medida (${measuredValueMm} mm) supera el 85% del diámetro (${objectDiameterMm} mm). A ángulos mayores a 115°, las puntas del calibre pierden precisión por contacto tangencial. Se sugiere medir un patrón más pequeño o usar cinta métrica flexible.`;
    }

    // s_real = D * arcsin(c / D)
    const sinHalf = measuredValueMm / objectDiameterMm;
    const arcRad = Math.asin(sinHalf);
    effectiveRealArcMm = roundMm(objectDiameterMm * arcRad, 4);
  }

  if (effectiveRealArcMm <= 0) {
    return {
      valid: false,
      error: 'La longitud de arco calculada es inválida.',
      expectedArcMm,
      measuredValueMm,
      mode,
      effectiveRealArcMm: 0,
      ratio: 1,
      computedSteps: currentSteps,
    };
  }

  const ratio = expectedArcMm / effectiveRealArcMm;

  // Descartar lecturas aberrantes
  if (ratio < 0.2 || ratio > 5.0) {
    return {
      valid: false,
      error: `La diferencia entre el arco esperado (${expectedArcMm} mm) y el real (${roundMm(effectiveRealArcMm, 2)} mm) supera los límites razonables de calibración (ratio ${roundMm(ratio, 2)}).`,
      expectedArcMm,
      measuredValueMm,
      mode,
      effectiveRealArcMm,
      ratio,
      computedSteps: currentSteps,
    };
  }

  const computedSteps = roundMm(currentSteps * ratio, 3);

  return {
    valid: true,
    warning,
    expectedArcMm,
    measuredValueMm,
    mode,
    effectiveRealArcMm,
    ratio,
    computedSteps,
  };
}

/**
 * Función compatible hacia atrás.
 */
export function computeLinearCalibratedSteps(
  currentSteps: number,
  expectedMm: number,
  measuredMm: number,
  mode: LinearMeasurementMode = 'surface_arc',
  objectDiameterMm?: number,
  isTapered?: boolean
): number | null {
  const result = computeDetailedLinearCalibration({
    currentSteps,
    expectedArcMm: expectedMm,
    measuredValueMm: measuredMm,
    mode,
    objectDiameterMm,
    isTapered,
  });
  return result.valid ? result.computedSteps : null;
}

export function loadRotaryCalibrationHistory(): RotaryCalibrationRecord[] {
  const storage = getStorage();
  if (!storage) return [];
  try {
    const raw = storage.getItem(STORAGE_KEY_CALIBRATION_LOG);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed) ? parsed : [];
  } catch {
    return [];
  }
}

export function addRotaryCalibrationRecord(record: Omit<RotaryCalibrationRecord, 'id' | 'timestampIso'>): RotaryCalibrationRecord {
  const newRecord: RotaryCalibrationRecord = {
    ...record,
    id: `calib-${Date.now()}-${Math.random().toString(36).substring(2, 6)}`,
    timestampIso: new Date().toISOString(),
  };
  const storage = getStorage();
  if (storage) {
    try {
      const history = loadRotaryCalibrationHistory();
      const updated = [newRecord, ...history].slice(0, 50);
      storage.setItem(STORAGE_KEY_CALIBRATION_LOG, JSON.stringify(updated));
    } catch (err) {
      console.error('Error al guardar registro de calibración:', err);
    }
  }
  return newRecord;
}

export function clearRotaryCalibrationHistory(): void {
  const storage = getStorage();
  if (!storage) return;
  try {
    storage.removeItem(STORAGE_KEY_CALIBRATION_LOG);
  } catch (err) {
    console.error('Error al limpiar historial de calibración:', err);
  }
}

// ============================================================================
// RECETAS GUARDADAS DE OBJETOS ROTATIVOS (TERMOS, MATES, VASOS + VEL/POT)
// ============================================================================

export const STORAGE_KEY_ROTARY_RECIPES = 'ASTRA_ROTARY_RECIPES_V1';

export interface RotaryJobRecipe {
  id: string;
  name: string;
  materialNote?: string;
  rotaryType: RotaryAccessoryType;
  objectDiameterMm: Millimeters;
  endDiameterMm?: Millimeters;
  usefulLengthMm: Millimeters;
  repeatCount: number;
  designRotationDeg: 0 | 90 | 180 | 270;
  chuckSide?: 'left_base' | 'left_rim';
  layerMode: 'image' | 'fill' | 'line';
  speedMmPerSec: number;
  maxPowerPercent: number;
  minPowerPercent: number;
  lineIntervalMm: number;
  passes: number;
  airAssist: boolean;
  bidirectional?: boolean;
  updatedAtIso: string;
}

export function loadRotaryRecipes(): RotaryJobRecipe[] {
  const storage = getStorage();
  if (!storage) return [];
  try {
    const raw = storage.getItem(STORAGE_KEY_ROTARY_RECIPES);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed) ? parsed : [];
  } catch {
    return [];
  }
}

export function saveRotaryRecipe(recipe: RotaryJobRecipe): RotaryJobRecipe[] {
  const current = loadRotaryRecipes().filter((r) => r.id !== recipe.id);
  const next = [recipe, ...current].slice(0, 40);
  const storage = getStorage();
  if (storage) {
    try {
      storage.setItem(STORAGE_KEY_ROTARY_RECIPES, JSON.stringify(next));
    } catch (err) {
      console.error('Error al guardar receta rotativa:', err);
    }
  }
  return next;
}

export function deleteRotaryRecipe(id: string): RotaryJobRecipe[] {
  const next = loadRotaryRecipes().filter((r) => r.id !== id);
  const storage = getStorage();
  if (storage) {
    try {
      storage.setItem(STORAGE_KEY_ROTARY_RECIPES, JSON.stringify(next));
    } catch (err) {
      console.error('Error al borrar receta rotativa:', err);
    }
  }
  return next;
}

// ============================================================================
// DETECCIÓN AUTOMÁTICA DE CONEXIÓN + AUTO-CALIBRACIÓN EN VANK 9060 (ASTRA STUDIO)
// ============================================================================

export const STORAGE_KEY_FLAT_GANTRY_BASELINE = 'ASTRA_FLAT_GANTRY_BASELINE_V1';

export interface FlatGantryRuidaBaseline {
  controllerIp: string;
  maxSpeedYMmS: number | null;
  cutAccelYMmS2: number | null;
  yStepRegisterRaw: number | null;
  capturedAtIso: string;
}

export interface RuidaRotaryTelemetrySnapshot {
  reachable: boolean;
  transport_mode: string | null;
  latency_ms: number | null;
  state_bits: number;
  is_running: boolean;
  is_paused: boolean;
  is_framing: boolean;
  max_speed_x_mm_s: number | null;
  max_speed_y_mm_s: number | null;
  cut_accel_x_mm_s2: number | null;
  cut_accel_y_mm_s2: number | null;
  scan_accel_y_mm_s2: number | null;
  idle_speed_mm_s: number | null;
  speed_factor: number | null;
  y_step_register_raw: number | null;
  u_step_register_raw: number | null;
  axis_flags_raw: number | null;
  files_count: number;
  rotary_file_names: string[];
}

export type RotaryConnectionDetectionState =
  | 'disconnected'
  | 'connected_rotary_signal'
  | 'connected_stepper_y_ready';

export interface RotaryAutoConnectAnalysis {
  connected: boolean;
  detectionState: RotaryConnectionDetectionState;
  hardwareSignalDetected: boolean;
  detectionReason: string;
  telemetryYStepRatio: number | null;
  recommendedProfile: RotaryAccessoryProfile;
  autoCalibration: {
    applied: boolean;
    source: 'verified_profile' | 'telemetry_ratio' | 'pending_astra_test';
    stepsPerRotation: number;
    calibrationScaleY: number;
    calibrationStatus: CalibrationStatus;
    rotationDirection: RotaryDirection;
    message: string;
  };
}

export function loadFlatGantryBaseline(): FlatGantryRuidaBaseline | null {
  const storage = getStorage();
  if (!storage) return null;
  try {
    const raw = storage.getItem(STORAGE_KEY_FLAT_GANTRY_BASELINE);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Partial<FlatGantryRuidaBaseline>;
    if (!parsed || typeof parsed.controllerIp !== 'string') return null;
    return {
      controllerIp: parsed.controllerIp,
      maxSpeedYMmS: typeof parsed.maxSpeedYMmS === 'number' ? parsed.maxSpeedYMmS : null,
      cutAccelYMmS2: typeof parsed.cutAccelYMmS2 === 'number' ? parsed.cutAccelYMmS2 : null,
      yStepRegisterRaw:
        typeof parsed.yStepRegisterRaw === 'number' ? parsed.yStepRegisterRaw : null,
      capturedAtIso:
        typeof parsed.capturedAtIso === 'string' ? parsed.capturedAtIso : new Date().toISOString(),
    };
  } catch {
    return null;
  }
}

export function saveFlatGantryBaseline(
  baseline: Omit<FlatGantryRuidaBaseline, 'capturedAtIso'>
): FlatGantryRuidaBaseline {
  const entry: FlatGantryRuidaBaseline = {
    ...baseline,
    capturedAtIso: new Date().toISOString(),
  };
  const storage = getStorage();
  if (storage) {
    try {
      storage.setItem(STORAGE_KEY_FLAT_GANTRY_BASELINE, JSON.stringify(entry));
    } catch {
      // Ignorar fallo de cuota
    }
  }
  return entry;
}

/**
 * Analiza la telemetría real de la Vank 9060 (Ruida RDC8445S) cuando se conecta el rotativo:
 * - Detecta si los registros de eje Y / velocidad Y muestran perfil rotativo activo o conexión en eje Y paso a paso.
 * - Selecciona automáticamente el perfil verificado vinculado a esa controladora y aplica su calibración.
 */
export function analyzeRuidaRotaryConnection(params: {
  telemetry: RuidaRotaryTelemetrySnapshot;
  profiles: RotaryAccessoryProfile[];
  activeProfileId?: string;
  controllerIp: string;
  flatBaseline?: FlatGantryRuidaBaseline | null;
}): RotaryAutoConnectAnalysis {
  const { telemetry, profiles, activeProfileId, controllerIp, flatBaseline } = params;
  const fallbackProfile =
    profiles.find((p) => p.id === activeProfileId) ??
    profiles.find((p) => p.id === 'vank-sanou-chuck') ??
    profiles[0] ??
    structuredClone(DEFAULT_ROTARY_ACCESSORY_PROFILES[0]);

  // Priorizar perfil verificado físicamente asociado a esta controladora
  const linkedVerified = profiles.find(
    (p) =>
      p.calibrationStatus === 'verified_physical' &&
      p.linkedControllerIp === controllerIp &&
      p.autoCalibrateOnConnect !== false
  );
  const anyVerified = profiles.find(
    (p) => p.calibrationStatus === 'verified_physical' && p.autoCalibrateOnConnect !== false
  );
  const recommendedProfile =
    fallbackProfile.calibrationStatus === 'verified_physical'
      ? fallbackProfile
      : linkedVerified ?? anyVerified ?? fallbackProfile;

  if (!telemetry.reachable) {
    return {
      connected: false,
      detectionState: 'disconnected',
      hardwareSignalDetected: false,
      detectionReason: `Vank 9060 (${controllerIp}) sin respuesta en red.`,
      telemetryYStepRatio: null,
      recommendedProfile,
      autoCalibration: {
        applied: false,
        source: 'pending_astra_test',
        stepsPerRotation: recommendedProfile.stepsPerRotation,
        calibrationScaleY: recommendedProfile.calibrationScaleY ?? 1,
        calibrationStatus: recommendedProfile.calibrationStatus,
        rotationDirection: recommendedProfile.rotationDirection,
        message: 'Conectá o encendé la Vank 9060 para detectar y auto-calibrar el rotativo.',
      },
    };
  }

  let telemetryYStepRatio: number | null = null;
  if (
    flatBaseline?.yStepRegisterRaw &&
    flatBaseline.yStepRegisterRaw > 0 &&
    telemetry.y_step_register_raw &&
    telemetry.y_step_register_raw > 0
  ) {
    const ratio = flatBaseline.yStepRegisterRaw / telemetry.y_step_register_raw;
    if (ratio >= 0.15 && ratio <= 6.0 && Math.abs(ratio - 1) > 0.02) {
      telemetryYStepRatio = roundMm(ratio, 4);
    }
  }

  const speedDroppedFromBaseline =
    flatBaseline?.maxSpeedYMmS &&
    telemetry.max_speed_y_mm_s &&
    telemetry.max_speed_y_mm_s <= flatBaseline.maxSpeedYMmS * 0.72;
  const accelDroppedFromBaseline =
    flatBaseline?.cutAccelYMmS2 &&
    telemetry.cut_accel_y_mm_s2 &&
    telemetry.cut_accel_y_mm_s2 <= flatBaseline.cutAccelYMmS2 * 0.72;
  const conservativeRotaryY =
    telemetry.max_speed_y_mm_s !== null &&
    telemetry.max_speed_y_mm_s > 0 &&
    telemetry.max_speed_y_mm_s <= 260;
  const hasRotaryFiles = telemetry.rotary_file_names.length > 0;

  const hardwareSignalDetected = Boolean(
    telemetryYStepRatio !== null ||
      speedDroppedFromBaseline ||
      accelDroppedFromBaseline ||
      conservativeRotaryY ||
      hasRotaryFiles
  );

  const detectionState: RotaryConnectionDetectionState = hardwareSignalDetected
    ? 'connected_rotary_signal'
    : 'connected_stepper_y_ready';

  const signalParts: string[] = [];
  if (telemetry.max_speed_y_mm_s !== null) {
    signalParts.push(`Vel.máx Y=${Math.round(telemetry.max_speed_y_mm_s)} mm/s`);
  }
  if (telemetry.y_step_register_raw !== null && telemetry.y_step_register_raw > 0) {
    signalParts.push(`Reg.Y=${telemetry.y_step_register_raw}`);
  }
  if (hasRotaryFiles) {
    signalParts.push(`Archivos rot.: ${telemetry.rotary_file_names.slice(0, 2).join(', ')}`);
  }

  const detectionReason = hardwareSignalDetected
    ? `Rotativo detectado en Vank 9060 (${signalParts.join(' · ') || telemetry.transport_mode || 'LAN'}).`
    : `Vank 9060 conectada (${telemetry.transport_mode || 'LAN'}${telemetry.latency_ms ? ` · ${telemetry.latency_ms} ms` : ''}). En el cable de paso Y sin sensor electrónico, Astra Studio aplica y calibra directamente ${recommendedProfile.name}.`;

  if (
    recommendedProfile.calibrationStatus === 'verified_physical' &&
    recommendedProfile.autoCalibrateOnConnect !== false
  ) {
    const scaleY = roundMm(recommendedProfile.calibrationScaleY ?? 1, 5);
    return {
      connected: true,
      detectionState,
      hardwareSignalDetected,
      detectionReason,
      telemetryYStepRatio,
      recommendedProfile,
      autoCalibration: {
        applied: true,
        source: 'verified_profile',
        stepsPerRotation: recommendedProfile.stepsPerRotation,
        calibrationScaleY: scaleY,
        calibrationStatus: 'verified_physical',
        rotationDirection: recommendedProfile.rotationDirection,
        message: `Auto-calibrado al conectar: "${recommendedProfile.name}" activo (${recommendedProfile.stepsPerRotation} pasos/vuelta · Escala Y directo .RD ${scaleY}×).`,
      },
    };
  }

  if (telemetryYStepRatio !== null) {
    const baseSteps = recommendedProfile.stepsPerRotation || 3200;
    const computedSteps = roundMm(baseSteps * telemetryYStepRatio, 2);
    return {
      connected: true,
      detectionState,
      hardwareSignalDetected: true,
      detectionReason,
      telemetryYStepRatio,
      recommendedProfile,
      autoCalibration: {
        applied: true,
        source: 'telemetry_ratio',
        stepsPerRotation: computedSteps,
        calibrationScaleY: telemetryYStepRatio,
        calibrationStatus: 'calculated_pending',
        rotationDirection: recommendedProfile.rotationDirection,
        message: `Relación de eje Y detectada en la controladora (${telemetryYStepRatio}× → ${computedSteps} pasos). Verificá 1 giro con "Auto-Calibrar Ahora".`,
      },
    };
  }

  return {
    connected: true,
    detectionState,
    hardwareSignalDetected,
    detectionReason,
    telemetryYStepRatio: null,
    recommendedProfile,
    autoCalibration: {
      applied: false,
      source: 'pending_astra_test',
      stepsPerRotation: recommendedProfile.stepsPerRotation,
      calibrationScaleY: recommendedProfile.calibrationScaleY ?? 1,
      calibrationStatus: recommendedProfile.calibrationStatus,
      rotationDirection: recommendedProfile.rotationDirection,
      message:
        'Vank 9060 conectada. Tocá "▶ Enviar Auto-Calibración a Vank 9060" para calibrar directo desde Astra Studio sin abrir LightBurn.',
    },
  };
}

/**
 * Calibra directamente el perfil en Astra Studio tras correr el test en Vank 9060 (sin LightBurn):
 * actualiza pasos/vuelta, factor escala Y directo en .RD (`calibrationScaleY`), marca estado `verified_physical`,
 * vincula la IP de la controladora para futura auto-calibración al conectar y registra historial.
 */
export function applyDirectAstraCalibration(params: {
  profileId: string;
  method: RotaryCalibrationMethod;
  currentSteps: number;
  currentScaleY: number;
  expectedValue: number;
  measuredValue: number;
  linearMode?: LinearMeasurementMode;
  objectDiameterMm?: number;
  isTapered?: boolean;
  controllerIp?: string;
  notes?: string;
}): {
  success: boolean;
  error?: string;
  updatedProfiles: RotaryAccessoryProfile[];
  updatedProfile: RotaryAccessoryProfile | null;
  computedSteps: number;
  calibrationScaleY: number;
} {
  const {
    profileId,
    method,
    currentSteps,
    currentScaleY,
    expectedValue,
    measuredValue,
    linearMode = 'surface_arc',
    objectDiameterMm,
    isTapered,
    controllerIp,
    notes,
  } = params;

  const current = loadRotaryAccessoryProfiles();
  const idx = current.findIndex((p) => p.id === profileId);
  if (idx < 0) {
    return {
      success: false,
      error: 'Perfil rotativo no encontrado.',
      updatedProfiles: current,
      updatedProfile: null,
      computedSteps: currentSteps,
      calibrationScaleY: currentScaleY,
    };
  }

  if (
    !Number.isFinite(currentSteps) ||
    currentSteps <= 0 ||
    !Number.isFinite(expectedValue) ||
    expectedValue <= 0 ||
    !Number.isFinite(measuredValue) ||
    measuredValue <= 0
  ) {
    return {
      success: false,
      error: 'Ingresá valores positivos válidos para calibrar.',
      updatedProfiles: current,
      updatedProfile: null,
      computedSteps: currentSteps,
      calibrationScaleY: currentScaleY,
    };
  }

  let effectiveMeasured = measuredValue;
  let ratio = expectedValue / measuredValue;
  let computedSteps = roundMm(currentSteps * ratio, 3);

  if (method === 'linear_caliper') {
    const detailed = computeDetailedLinearCalibration({
      currentSteps,
      expectedArcMm: expectedValue,
      measuredValueMm: measuredValue,
      mode: linearMode,
      objectDiameterMm,
      isTapered,
    });
    if (!detailed.valid) {
      return {
        success: false,
        error: detailed.error || 'Error en cálculo geométrico de calibración.',
        updatedProfiles: current,
        updatedProfile: null,
        computedSteps: currentSteps,
        calibrationScaleY: currentScaleY,
      };
    }
    effectiveMeasured = detailed.effectiveRealArcMm;
    ratio = detailed.ratio;
    computedSteps = detailed.computedSteps;
  } else if (ratio < 0.15 || ratio > 6.0) {
    return {
      success: false,
      error: `El ángulo medido (${measuredValue}°) está fuera del rango compensable (60°..2400°).`,
      updatedProfiles: current,
      updatedProfile: null,
      computedSteps: currentSteps,
      calibrationScaleY: currentScaleY,
    };
  }

  const baseScale =
    Number.isFinite(currentScaleY) && currentScaleY > 0.05 ? currentScaleY : 1;
  const nextScaleY = roundMm(Math.max(0.15, Math.min(6.0, baseScale * ratio)), 5);
  const existing = current[idx];
  const nowIso = new Date().toISOString();

  const updatedProfile: RotaryAccessoryProfile = {
    ...existing,
    stepsPerRotation: computedSteps,
    proposedStepsPerRotation: undefined,
    previousStepsPerRotation: existing.previousStepsPerRotation ?? existing.stepsPerRotation,
    calibrationScaleY: nextScaleY,
    linkedControllerIp: controllerIp || existing.linkedControllerIp,
    autoCalibrateOnConnect: true,
    calibrationStatus: 'verified_physical',
    isCalibrated: true,
    calibratedAtIso: nowIso,
    calibrationMethod: method,
    verificationEvidence: {
      method,
      expectedValue,
      measuredValue,
      effectiveRealArcMm: effectiveMeasured,
      linearMode: method === 'linear_caliper' ? linearMode : undefined,
      operatorNotes:
        notes ||
        `Calibrado automáticamente en Astra Studio (${computedSteps} pasos/vuelta · Escala Y ${nextScaleY}×).`,
      verifiedAtIso: nowIso,
    },
  };

  const updatedProfiles = [...current];
  updatedProfiles[idx] = updatedProfile;
  saveRotaryAccessoryProfiles(updatedProfiles);
  addRotaryCalibrationRecord({
    accessoryId: updatedProfile.id,
    accessoryName: updatedProfile.name,
    method,
    initialSteps: existing.stepsPerRotation,
    expectedValue,
    measuredValue,
    computedSteps,
    linearMode: method === 'linear_caliper' ? linearMode : undefined,
    effectiveRealArcMm: effectiveMeasured,
    operatorNotes: updatedProfile.verificationEvidence?.operatorNotes,
  });

  return {
    success: true,
    updatedProfiles,
    updatedProfile,
    computedSteps,
    calibrationScaleY: nextScaleY,
  };
}
