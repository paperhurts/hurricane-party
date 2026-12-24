import { mount } from "svelte";
import "../app.css";
import "./chrome.css";
import Playlist from "./Playlist.svelte";
import { refuseDrops } from "../lib/drops";
import { ringForTab } from "../lib/tabring";

refuseDrops();
ringForTab();

mount(Playlist, { target: document.getElementById("app")! });
