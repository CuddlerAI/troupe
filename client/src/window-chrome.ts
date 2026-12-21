export interface WindowChrome {
  platform: string;
  isFullScreen(): Promise<boolean>;
  onFullScreenChange(listener: (fullScreen: boolean) => void): () => void;
}
