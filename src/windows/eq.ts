import { mount } from "svelte";
import "../app.css";
import "./chrome.css";
import Eq from "./Eq.svelte";
import { refuseDrops } from "../lib/drops";

refuseDrops();

mount(Eq, { target: document.getElementById("app")! });
