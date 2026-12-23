import { defineConfig } from 'vite';

export default defineConfig({ base: '/app/', build: { outDir: process.env['SHELL_BUILD_DIR'] } });
