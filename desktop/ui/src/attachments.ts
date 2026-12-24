// Images waiting to go with the next task. The runtime checks them again.
import type { Image } from "./api";

export const MAX_IMAGES = 8;
const MAX_BYTES = 5 * 1024 * 1024;
const TYPES = ["image/png", "image/jpeg", "image/gif", "image/webp"];

export type Attachment = Image & { url: string };

const asDataUrl = (file: File) =>
  new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result));
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(file);
  });

export async function readImages(files: File[]): Promise<{ images: Attachment[]; problem: string | null }> {
  const images: Attachment[] = [];
  let problem: string | null = null;
  for (const file of files) {
    if (!TYPES.includes(file.type)) problem = `${file.name} is not a PNG, JPEG, GIF or WebP image.`;
    else if (file.size > MAX_BYTES) problem = `${file.name} is larger than 5 MiB.`;
    else {
      const data = Array.from(new Uint8Array(await file.arrayBuffer()));
      images.push({ name: file.name, data, url: await asDataUrl(file) });
    }
  }
  return { images, problem };
}
