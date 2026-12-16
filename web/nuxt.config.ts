// https://nuxt.com/docs/api/configuration/nuxt-config
export default defineNuxtConfig({
  compatibilityDate: '2025-07-15',
  ssr: false,
  modules: ['@nuxt/ui', '@nuxt/eslint'],
  devtools: { enabled: false },
  nitro: {
    devProxy: {
      '/api': { target: 'http://127.0.0.1:8080', changeOrigin: true },
      '/r': { target: 'http://127.0.0.1:8080', changeOrigin: true },
    },
  },
})
