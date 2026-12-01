import {BoundingBox,LabelDesign,Point2D,NestingConfig} from '../types';

export type DetectedCutShapeCategory = 'rectangular' | 'circular' | 'other';

function cleanClosedPolygonVertices(points: Point2D[]): Point2D[] {
  const dedup: Point2D[] = [];
  for (const pt of points) {
    if (
      dedup.length === 0 ||
      Math.hypot(pt.x - dedup[dedup.length - 1].x, pt.y - dedup[dedup.length - 1].y) > 1e-4
    ) {
      dedup.push(pt);
    }
  }
  if (
    dedup.length >= 2 &&
    Math.hypot(dedup[0].x - dedup[dedup.length - 1].x, dedup[0].y - dedup[dedup.length - 1].y) <= 1e-4
  ) {
    dedup.pop();
  }
  return dedup;
}

/**
 * Detecta geométricamente si un contorno cerrado corresponde a un rectángulo ortogonal a los ejes.
 * Soporta puntos intermedios colineales provenientes de DXF, SVG, LBRN2, AI o RD.
 */
export function isAxisAlignedRectangleContour(
  points?: Point2D[],
  areaToleranceRatio = 0.03
): boolean {
  if (!points || points.length < 4) return false;
  const verts = cleanClosedPolygonVertices(points);
  if (verts.length < 4) return false;

  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  for (const p of verts) {
    if (p.x < minX) minX = p.x;
    if (p.y < minY) minY = p.y;
    if (p.x > maxX) maxX = p.x;
    if (p.y > maxY) maxY = p.y;
  }
  const width = maxX - minX;
  const height = maxY - minY;
  if (width <= 1e-4 || height <= 1e-4) return false;

  const colTol = Math.max(0.005, Math.min(width, height) * 0.005);
  const corners: Point2D[] = [];
  for (let i = 0; i < verts.length; i++) {
    const prev = verts[(i - 1 + verts.length) % verts.length];
    const curr = verts[i];
    const next = verts[(i + 1) % verts.length];
    const vx1 = curr.x - prev.x;
    const vy1 = curr.y - prev.y;
    const vx2 = next.x - curr.x;
    const vy2 = next.y - curr.y;
    const segLen = Math.hypot(next.x - prev.x, next.y - prev.y);
    if (segLen > 1e-6) {
      const perpDist = Math.abs(vx1 * (next.y - prev.y) - vy1 * (next.x - prev.x)) / segLen;
      const dot = vx1 * vx2 + vy1 * vy2;
      if (perpDist <= colTol && dot > 0) {
        continue;
      }
    }
    corners.push(curr);
  }

  if (corners.length !== 4) return false;

  const axisTol = Math.max(0.01, Math.min(width, height) * 0.02);
  let lastOrientation: 'h' | 'v' | null = null;
  for (let i = 0; i < 4; i++) {
    const a = corners[i];
    const b = corners[(i + 1) % 4];
    const dx = Math.abs(b.x - a.x);
    const dy = Math.abs(b.y - a.y);
    const isH = dy <= axisTol && dx > axisTol;
    const isV = dx <= axisTol && dy > axisTol;
    if (!isH && !isV) return false;
    const ori: 'h' | 'v' = isH ? 'h' : 'v';
    if (lastOrientation === ori) return false;
    lastOrientation = ori;
  }

  // Verificar que el área real coincide con el área del rectángulo envolvente
  let twiceArea = 0;
  for (let i = 0; i < corners.length; i++) {
    const a = corners[i];
    const b = corners[(i + 1) % corners.length];
    twiceArea += a.x * b.y - b.x * a.y;
  }
  const polyArea = Math.abs(twiceArea) / 2;
  const boxArea = width * height;
  return Math.abs(polyArea - boxArea) / Math.max(1e-6, boxArea) <= areaToleranceRatio;
}

/**
 * Detecta geométricamente si un contorno cerrado corresponde a un círculo o elipse/óvalo.
 */
export function isCircularOrOvalContour(points?: Point2D[]): boolean {
  if (!points || points.length < 12) return false;
  const verts = cleanClosedPolygonVertices(points);
  if (verts.length < 12) return false;

  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  for (const p of verts) {
    if (p.x < minX) minX = p.x;
    if (p.y < minY) minY = p.y;
    if (p.x > maxX) maxX = p.x;
    if (p.y > maxY) maxY = p.y;
  }
  const rx = (maxX - minX) / 2;
  const ry = (maxY - minY) / 2;
  if (rx <= 1e-4 || ry <= 1e-4) return false;

  const cx = (minX + maxX) / 2;
  const cy = (minY + maxY) / 2;
  let quadrants = 0;
  for (const p of verts) {
    const nx = (p.x - cx) / rx;
    const ny = (p.y - cy) / ry;
    const normDist = Math.hypot(nx, ny);
    if (Math.abs(normDist - 1) > 0.14) return false;
    if (nx >= 0 && ny >= 0) quadrants |= 1;
    else if (nx < 0 && ny >= 0) quadrants |= 2;
    else if (nx < 0 && ny < 0) quadrants |= 4;
    else quadrants |= 8;
  }
  return quadrants === 15;
}

export function supportsSharedCuts(d:LabelDesign):boolean {
 return (
   ['rectangle','square'].includes(d.shape) ||
   (d.shape==='rounded_rect' && d.cornerRadiusMm===0) ||
   (d.shape==='custom_polygon' && isAxisAlignedRectangleContour(d.customPolygonNormalized))
 );
}

/**
 * Clasifica la forma de corte efectiva (declarada o detectada geométricamente sobre el contorno).
 */
export function detectDesignCutShapeCategory(
  design: LabelDesign,
  sampleCutPoints?: Point2D[]
): DetectedCutShapeCategory {
  if (
    design.shape === 'rectangle' ||
    design.shape === 'square' ||
    (design.shape === 'rounded_rect' && design.cornerRadiusMm === 0)
  ) {
    return 'rectangular';
  }
  if (design.shape === 'circle' || design.shape === 'oval') {
    return 'circular';
  }
  const contourPts =
    sampleCutPoints && sampleCutPoints.length >= 4
      ? sampleCutPoints
      : design.customPolygonNormalized;
  if (isAxisAlignedRectangleContour(contourPts)) {
    return 'rectangular';
  }
  if (isCircularOrOvalContour(contourPts)) {
    return 'circular';
  }
  return 'other';
}

/**
 * Devuelve la separación óptima X e Y entre etiquetas según la forma detectada:
 * - Rectangular → 0 mm (aprovechamiento máximo sin desperdicio entre piezas)
 * - Circular / Ovalada → 1 mm X / 1 mm Y
 * - Contorno redondeado o especial → 0.5 mm X / 0.5 mm Y
 */
export function getRecommendedSpacingForDesign(
  design: LabelDesign,
  sampleCutPoints?: Point2D[]
): {
  shapeCategory: DetectedCutShapeCategory;
  gapXMm: number;
  gapYMm: number;
  label: string;
} {
  const shapeCategory = detectDesignCutShapeCategory(design, sampleCutPoints);
  if (shapeCategory === 'rectangular') {
    return {
      shapeCategory,
      gapXMm: 0,
      gapYMm: 0,
      label: 'Rectangular · 0 mm',
    };
  }
  if (shapeCategory === 'circular') {
    return {
      shapeCategory,
      gapXMm: 1,
      gapYMm: 1,
      label: 'Circular · 1 mm',
    };
  }
  return {
    shapeCategory,
    gapXMm: 0.5,
    gapYMm: 0.5,
    label: 'Contorno especial · 0.5 mm',
  };
}

/**
 * Deduplica bordes coincidentes cuando un trabajo tiene múltiples rectángulos ortogonales
 * tocándose con separación 0 mm y sin compensación de kerf.
 */
export function tryResolveSharedCutSegmentsForInstances(
  instances: Array<{ cutContour: { points: Point2D[]; boundingBox: BoundingBox } }>,
  gapXMm: number,
  gapYMm: number,
  kerfCompensationMm = 0
): [Point2D, Point2D][] | null {
  if (instances.length <= 1) return null;
  if (Math.abs(gapXMm) > 0.001 || Math.abs(gapYMm) > 0.001) return null;
  if (Math.abs(kerfCompensationMm) > 0.0001) return null;

  const boxes: BoundingBox[] = [];
  for (const inst of instances) {
    if (!inst.cutContour || !isAxisAlignedRectangleContour(inst.cutContour.points)) {
      return null;
    }
    boxes.push(inst.cutContour.boundingBox);
  }
  if (boxes.length <= 1) return null;
  return sharedCutLines(boxes);
}
/** Union of collinear rectangle edges. Each physical stretch is emitted once. */
export function sharedCutLines(boxes:BoundingBox[]):[Point2D,Point2D][] {
 const groups=new Map<string,{vertical:boolean,fixed:number,ranges:[number,number][]}>();
 const add=(vertical:boolean,fixed:number,start:number,end:number)=>{
  const key=`${vertical?'v':'h'}:${fixed.toFixed(4)}`;
  if(!groups.has(key))groups.set(key,{vertical,fixed,ranges:[]});
  groups.get(key)!.ranges.push([start,end]);
 };
 for(const b of boxes){add(false,b.minY,b.minX,b.maxX);add(false,b.maxY,b.minX,b.maxX);add(true,b.minX,b.minY,b.maxY);add(true,b.maxX,b.minY,b.maxY);}
 const lines:[Point2D,Point2D][]=[];
 for(const {vertical,fixed,ranges} of groups.values()){
  ranges.sort((a,b)=>a[0]-b[0]);let [start,end]=ranges[0];
  const emit=()=>lines.push(vertical?[{x:fixed,y:start},{x:fixed,y:end}]:[{x:start,y:fixed},{x:end,y:fixed}]);
  for(const [a,b] of ranges.slice(1)){if(a<=end+0.0001)end=Math.max(end,b);else{emit();start=a;end=b;}}
  emit();
 }
 return lines;
}

/** Reconcile a saved or edited design with the available cutting modes. */
export function compatibleCutConfig(design:LabelDesign, config:NestingConfig):NestingConfig {
 if (!config.sharedCutLines || (supportsSharedCuts(design) && design.kerfCompensationMm===0)) return config;
 return {...config,sharedCutLines:false,gapXMm:config.gapXMm>0?config.gapXMm:0.1,gapYMm:config.gapYMm>0?config.gapYMm:0.1};
}
