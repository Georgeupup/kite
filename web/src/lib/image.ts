// 手机照片动辄几 MB，发给 Claude 前缩到长边 1600px 的 JPEG（Claude 单张图片有大小上限）
export type Img = { media_type: string; data: string; url: string };

export async function prepare(file: File, max = 1600): Promise<Img> {
  const bmp = await createImageBitmap(file);
  const scale = Math.min(1, max / Math.max(bmp.width, bmp.height));
  const w = Math.round(bmp.width * scale), h = Math.round(bmp.height * scale);
  const canvas = document.createElement('canvas');
  canvas.width = w;
  canvas.height = h;
  canvas.getContext('2d')!.drawImage(bmp, 0, 0, w, h);
  const url = canvas.toDataURL('image/jpeg', 0.85);
  return { media_type: 'image/jpeg', data: url.split(',')[1], url };
}
