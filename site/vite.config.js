import { defineConfig } from 'vite';
export default defineConfig({base:'./',build:{rollupOptions:{input:{main:'index.html',credits:'credits.html'},output:{manualChunks(id){if(id.includes('/node_modules/three/'))return 'three';}}}}});
