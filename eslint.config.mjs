import tseslint from "typescript-eslint";
export default tseslint.config(
  { ignores: ["src/types/**", "src-tauri/**", "dist/**", "node_modules/**"] },
  {
    files: ["src/**/*.ts", "vite.config.ts"],
    languageOptions: { parser: tseslint.parser },
    plugins: { "@typescript-eslint": tseslint.plugin },
    rules: {
      "no-debugger": "error",
      "no-constant-condition": "error",
      "@typescript-eslint/no-floating-promises": "off",
    },
  },
);
