// 需求面板的液体：每个需求核心和每个会话胶囊都是几颗元球，片元着色器把它们融成水滴并画出状态效果
export const MAX_SESSIONS = 40;
/** 面板上最多画这么多个需求；它们占组编号 0 起，自由区的会话占后面 FREE_SLOTS 个 */
export const MAX_REQUIREMENTS = 48;
export const FREE_SLOTS = 8;
export const MAX_GROUPS = MAX_REQUIREMENTS + FREE_SLOTS;
/** 正在拖动的胶囊没落进需求时用的组编号，它会和需求水滴融在一起 */
export const DRAG_GROUP = MAX_GROUPS - 1;
/** 每个会话 3 颗球、每个需求 2 颗球，按上限留够，不会有胶囊缺一截 */
export const MAX_BALLS = MAX_SESSIONS * 3 + MAX_REQUIREMENTS * 2;
/** 球的编号 = 组编号 + CODE_BASE ×（会话序号 + 1），必须大于 MAX_GROUPS */
export const CODE_BASE = 64;

/** 会话状态在着色器里的编号 */
export const STATUS_CODE = { idle: 0, running: 1, waiting: 2, done: 3, failed: 4 } as const;
export type DropStatus = keyof typeof STATUS_CODE;

export interface Colors {
  bg: number[];
  chip: number[];
  dark: number;
  hue: number[][];
  status: number[][];
}

const VERTEX = `#version 300 es
in vec2 p; void main(){ gl_Position=vec4(p,0.,1.); }`;

const FRAGMENT = `#version 300 es
precision highp float;
uniform vec2 uRes; uniform float uTime; uniform int uCount; uniform float uScale; uniform float uMotion; uniform float uBand;
uniform vec4 uBall[${MAX_BALLS}];
uniform vec4 uGroup[${MAX_GROUPS}];
uniform vec4 uSess[${MAX_SESSIONS}];
uniform vec3 uHue[5]; uniform vec3 uStat[5];
uniform vec3 uBg; uniform vec3 uChip; uniform float uDark;
out vec4 o;
float hash(vec2 p){p=fract(p*vec2(123.34,456.21));p+=dot(p,p+45.32);return fract(p.x*p.y);}
float noise(vec2 p){vec2 i=floor(p),f=fract(p);f=f*f*(3.-2.*f);return mix(mix(hash(i),hash(i+vec2(1,0)),f.x),mix(hash(i+vec2(0,1)),hash(i+1.),f.x),f.y);}
void main(){
  vec2 p=gl_FragCoord.xy;
  float acc[${MAX_GROUPS}]; for(int i=0;i<${MAX_GROUPS};i++) acc[i]=0.;
  float sacc[${MAX_SESSIONS}]; for(int i=0;i<${MAX_SESSIONS};i++) sacc[i]=0.;
  for(int i=0;i<${MAX_BALLS};i++){
    if(i>=uCount) break;
    vec4 b=uBall[i]; vec2 d=p-b.xy; float f=b.z*b.z/(dot(d,d)+1.);
    float code=b.w; int g=int(mod(code,${CODE_BASE}.)+.5); int s=int(floor(code/${CODE_BASE}.)+.5)-1;
    if(p.y<uBand && g<${MAX_REQUIREMENTS}) continue;
    acc[g]+=f; if(s>=0) sacc[s]+=f;
  }
  int g=0; float F=0.; for(int i=0;i<${MAX_GROUPS};i++){ if(acc[i]>F){F=acc[i];g=i;} }
  int si=-1; float S=0.; for(int i=0;i<${MAX_SESSIONS};i++){ if(sacc[i]>S){S=sacc[i];si=i;} }
  vec4 grp=uGroup[g]; vec3 tint=grp.rgb; float hot=grp.a;
  // 正在拖的胶囊和需求靠近时融成一体，颜色按场强四次方加权只在连接处渐变；不同需求互不相融，别的需求按 b³/a² 从本组扣掉，挨近处留一道圆润的缝而不是折痕
  if(F>0. && (g<${MAX_REQUIREMENTS} || g==${DRAG_GROUP})){
    // CROSS 在两列间距最窄（380 像素）时试过 .35 到 .65，拖着的胶囊都要贴近到 20 像素左右才连上，取中间值
    const float CROSS=.5;
    // 拖着的胶囊只和最近的那个需求融合；要是让它和所有需求融合，它和需求的交界两边算法不同，会画出锯齿
    int own=g;
    if(g==${DRAG_GROUP}){ float m=-1.; for(int i=0;i<${MAX_REQUIREMENTS};i++){ if(acc[i]>m){m=acc[i];own=i;} } }
    float top=F; float W=0.; float A=0.; float AW=0.; float R=0.; tint=vec3(0.); hot=0.;
    for(int i=0;i<${MAX_GROUPS};i++){
      if(i>=${MAX_REQUIREMENTS} && i!=${DRAG_GROUP}) continue;
      float a=acc[i]; float r=a/top;
      if(i!=own && i!=${DRAG_GROUP}){ R+=a*r*r; continue; }
      float w=r*r*r*r; A+=a; AW+=a*w; W+=w; tint+=uGroup[i].rgb*w; hot+=uGroup[i].a*w;
    }
    tint/=W; hot/=W; F=mix(AW/W,A,CROSS)-R;
  }
  float t=uTime;
  float outer=smoothstep(.30,.95,F)*(1.-smoothstep(.95,1.05,F));
  vec3 bg=uBg - outer*mix(.045,0.,uDark) + outer*tint*mix(0.,.10,uDark);
  float edge=smoothstep(.96,1.04,F);
  float h=clamp((F-1.)/2.2,0.,1.); h=sqrt(h);
  vec2 grad=vec2(dFdx(h),dFdy(h))/uScale;
  vec3 n=normalize(vec3(-grad*18.,1.));
  vec3 L=normalize(vec3(-.45,.55,.85));
  float diff=clamp(dot(n,L),0.,1.);
  float spec=pow(clamp(dot(reflect(-L,n),vec3(0,0,1)),0.,1.),36.);
  float caust=noise(p/uScale*.010)*.6+noise(p/uScale*.022)*.4;
  float rim=1.-smoothstep(1.0,1.7,F);
  vec3 body=mix(uBg,tint,mix(.16,.30,uDark)+.07*caust+.10*hot);
  body+=spec*mix(.65,.40,uDark)+(diff-.6)*.05;
  body=mix(body,mix(tint,vec3(1.),mix(.55,.25,uDark)),rim*(.40+.45*hot));
  vec3 col=mix(bg,body,edge);
  if(si>=0){
    vec4 ss=uSess[si]; int st=int(ss.x+.5); float hue=ss.y; float phase=ss.w;
    float cap=smoothstep(1.02,1.12,S);
    vec3 sc=uStat[st];
    vec3 chip=mix(uChip,tint,mix(.06,.10,uDark));
    float sh=pow(clamp(dot(reflect(-L,n),vec3(0,0,1)),0.,1.),60.);
    vec3 capCol=chip+sh*.25;
    if(st==4) capCol=mix(capCol,sc,.10);
    col=mix(col,capCol,cap*.94);
    float band=smoothstep(.86,1.02,S)*(1.-smoothstep(1.02,1.24,S));
    if(st==1){
      float flow=uMotion>.5 ? .5+.5*sin((p.x/uScale)*.06-t*4.+phase) : .7;
      col+=sc*band*(.35+.65*flow);
    } else if(st==2){
      float pulse=uMotion>.5 ? fract(t*.7+phase) : .3;
      float ring=smoothstep(.55+.4*pulse,.75+.4*pulse,S)*(1.-smoothstep(.95,1.02,S));
      col=mix(col,sc,ring*(1.-pulse)*.75+band*.55);
    } else if(st==3){ col=mix(col,sc,band*.45); }
    else if(st==4){ col=mix(col,sc,band*.7); }
    if(hue>=0.){ col=mix(col,uHue[int(hue+.5)],smoothstep(1.10,1.16,S)*(1.-smoothstep(1.16,1.26,S))*.85); }
  }
  o=vec4(col,1.);
}`;

/** 一帧要画的东西：球的位置半径和归属、每个组的颜色、每个会话的状态 */
export interface Frame {
  balls: Float32Array;
  count: number;
  groups: Float32Array;
  sessions: Float32Array;
  time: number;
  motion: boolean;
  /** 底部自由区的高度（设备像素）；需求的水滴画到这里就截断，不压住自由区 */
  band: number;
}

export class Liquid {
  private gl: WebGL2RenderingContext;
  private uniforms: Record<string, WebGLUniformLocation | null> = {};
  private scale = 1;

  /** 浏览器不支持 WebGL2 或着色器编译失败时抛出，调用方改用简化画法 */
  constructor(canvas: HTMLCanvasElement) {
    const gl = canvas.getContext('webgl2', { antialias: false, alpha: false, premultipliedAlpha: false });
    if (!gl) throw new Error('没有 WebGL2');
    this.gl = gl;
    const compile = (type: number, source: string) => {
      const shader = gl.createShader(type)!;
      gl.shaderSource(shader, source);
      gl.compileShader(shader);
      if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) throw new Error(gl.getShaderInfoLog(shader) ?? '着色器编译失败');
      return shader;
    };
    const program = gl.createProgram()!;
    gl.attachShader(program, compile(gl.VERTEX_SHADER, VERTEX));
    gl.attachShader(program, compile(gl.FRAGMENT_SHADER, FRAGMENT));
    gl.linkProgram(program);
    if (!gl.getProgramParameter(program, gl.LINK_STATUS)) throw new Error(gl.getProgramInfoLog(program) ?? '着色器链接失败');
    gl.useProgram(program);
    const buffer = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
    const position = gl.getAttribLocation(program, 'p');
    gl.enableVertexAttribArray(position);
    gl.vertexAttribPointer(position, 2, gl.FLOAT, false, 0, 0);
    for (const name of ['uRes', 'uTime', 'uCount', 'uScale', 'uMotion', 'uBand', 'uBall', 'uGroup', 'uSess', 'uHue', 'uStat', 'uBg', 'uChip', 'uDark']) {
      this.uniforms[name] = gl.getUniformLocation(program, name);
    }
  }

  /** 尺寸没变时不重设画布，重设会重新分配显存 */
  resize(width: number, height: number, scale: number) {
    this.scale = scale;
    const w = Math.round(width * scale);
    const h = Math.round(height * scale);
    if (this.gl.canvas.width === w && this.gl.canvas.height === h) return;
    this.gl.canvas.width = w;
    this.gl.canvas.height = h;
    this.gl.viewport(0, 0, w, h);
  }

  draw(frame: Frame, colors: Colors) {
    const { gl, uniforms: u } = this;
    gl.uniform2f(u.uRes, gl.canvas.width, gl.canvas.height);
    gl.uniform1f(u.uTime, frame.time);
    gl.uniform1i(u.uCount, frame.count);
    gl.uniform1f(u.uScale, this.scale);
    gl.uniform1f(u.uMotion, frame.motion ? 1 : 0);
    gl.uniform1f(u.uBand, frame.band);
    gl.uniform4fv(u.uBall, frame.balls);
    gl.uniform4fv(u.uGroup, frame.groups);
    gl.uniform4fv(u.uSess, frame.sessions);
    gl.uniform3fv(u.uHue, colors.hue.flat());
    gl.uniform3fv(u.uStat, colors.status.flat());
    gl.uniform3fv(u.uBg, colors.bg);
    gl.uniform3fv(u.uChip, colors.chip);
    gl.uniform1f(u.uDark, colors.dark);
    gl.drawArrays(gl.TRIANGLES, 0, 3);
  }

  /** 调用后这个画布不能再用：再拿上下文会拿到已经丢失的那个 */
  dispose() {
    this.gl.getExtension('WEBGL_lose_context')?.loseContext();
  }
}
