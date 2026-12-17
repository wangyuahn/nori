import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';

// In development the UI runs on its own port and forwards the server's routes to `nori serve`.
const server = 'http://127.0.0.1:8787';

export default defineConfig({
  plugins: [react()],
  server: {
    port: 1420,
    strictPort: true,
    proxy: {
      '/api': { target: server, changeOrigin: true },
      '/pkg': { target: server, changeOrigin: true },
      '/links': { target: server, changeOrigin: true },
    },
  },
  preview: {
    port: 1420,
    strictPort: true,
    proxy: {
      '/api': { target: server, changeOrigin: true },
      '/pkg': { target: server, changeOrigin: true },
      '/links': { target: server, changeOrigin: true },
    },
  },
  clearScreen: false,
});
