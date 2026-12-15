import { pathnameOutput } from "@santi020k/og";
import { getGeneratedSocialImagePath } from "./generated-social-image";

export const getSocialImagePath = (pathname: string) =>
  getGeneratedSocialImagePath(pathname) ?? `/og/pages/${pathnameOutput(pathname)}`;
