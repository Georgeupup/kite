import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';

// 开发时把 /ws 转给本机的 kitecode
export default defineConfig({
  plugins: [react()],
  server: { port: 5173, proxy: { '/ws': { target: 'ws://127.0.0.1:8000', ws: true } } },
});
