/**
 * The way to the home repo page from the app's first script: this small chunk, not that script, carries the list of
 * files the page is made of, so the page costs a first visit nothing.
 */
export const loadHomeRepoPage = () => import("./HomeRepoPage").then(m => m.HomeRepoPage);
