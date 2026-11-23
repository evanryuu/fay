/** vite 把导入的图片换成打包后的地址 */
declare module '*.png' {
  const url: string;
  export default url;
}
